//! Credit-note integration tests.
//!
//! What these tests protect, in order of importance:
//!  1. A return gives back exactly what was returned: stock, money and a
//!     document that explains it.
//!  2. No sequence of notes can return more than was sold.
//!  3. A rejected note leaves NOTHING: no document, no stock movement, no money
//!     movement.
//!  4. The refund leaves the wallets that received the payment.

use crate::common;

use common::{app, seed_user_with_password};
use organox::auth::model::Role;
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{
    self as catalog, CreateProductInput, RecordMovementInput, UpdateProductInput,
};
use organox::credit_notes::model::ReturnLine;
use organox::credit_notes::service::{self as credit_notes, CreditNotesError};
use organox::customer_accounts::repository as ledger;
use organox::customers::service::{self as customers, CreateCustomerInput, UpdateCustomerInput};
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::sales::model::SalePaymentInput;
use organox::sales::service as sales;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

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

async fn balance(pool: &PgPool, wallet: Uuid) -> Decimal {
    payments::get_wallet(pool, wallet)
        .await
        .expect("wallet")
        .balance
}

async fn wallet_of(pool: &PgPool, method: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT wallet_id FROM payment_methods WHERE id = $1")
        .bind(method)
        .fetch_one(pool)
        .await
        .expect("method wallet")
}

/// The cash wallet and method, created once per test database so a test that
/// charges twice does not collide on the unique name.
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

/// A charged sale of `quantity` units, paid in cash.
async fn charged_sale(
    pool: &PgPool,
    actor: Uuid,
    product: Uuid,
    quantity: Decimal,
) -> (Uuid, Uuid, Decimal) {
    let (sale, _) = sales::open_draft(pool, actor).await.expect("draft");
    sales::add_item(pool, sale, product, quantity)
        .await
        .expect("item");
    let sale = sales::get(pool, sale).await.expect("sale");
    let total = sale.total();
    let method = cash(pool).await;

    sales::complete(
        pool,
        sale.id,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: total,
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect("charge");

    (sale.id, method, total)
}

async fn note_count(pool: &PgPool, sale: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM credit_notes WHERE sale_id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .expect("count")
}

async fn return_movement_count(pool: &PgPool, product: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM stock_movements WHERE product_id = $1 AND reason = 'return'",
    )
    .bind(product)
    .fetch_one(pool)
    .await
    .expect("count")
}

fn line(product: Uuid, quantity: Decimal) -> ReturnLine {
    ReturnLine {
        product_id: product,
        quantity,
    }
}

// --- A return gives back what came back ---------------------------------

#[sqlx::test]
async fn a_full_return_gives_back_the_stock_and_the_money(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, method, total) = charged_sale(&pool, actor, product, dec!(3)).await;
    let wallet = wallet_of(&pool, method).await;

    assert_eq!(total, dec!(4501.50));
    assert_eq!(current_stock(&pool, product).await, dec!(7));
    assert_eq!(balance(&pool, wallet).await, dec!(4501.50));

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "Customer changed their mind",
        &[line(product, dec!(3))],
    )
    .await
    .expect("credit note");

    assert_eq!(note.note.total, dec!(4501.50));
    assert_eq!(note.note.sale_id, sale);
    assert_eq!(note.items.len(), 1);
    assert_eq!(note.items[0].quantity, dec!(3));
    // The price is the one that was charged, not today's product price.
    assert_eq!(note.items[0].unit_price, dec!(1500.50));
    assert_eq!(note.items[0].subtotal(), dec!(4501.50));

    let source: (Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT sale_id, purchase_id, credit_note_id, purchase_return_id \
         FROM stock_movements WHERE product_id = $1 AND reason = 'return'",
    )
    .bind(product)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source, (None, None, Some(note.note.id), None));

    assert_eq!(note.refunds.len(), 1);
    assert_eq!(note.refunds[0].wallet_id, wallet);
    assert_eq!(note.refunds[0].wallet_name, "Caja");
    assert_eq!(note.refunds[0].payment_method_name, "Cash");
    assert_eq!(note.refunds[0].amount, dec!(4501.50));

    // The goods are back and the money is gone, both as ledger entries.
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(balance(&pool, wallet).await, Decimal::ZERO);
    assert_eq!(note_count(&pool, sale).await, 1);
}

#[sqlx::test]
async fn a_partial_return_moves_only_what_came_back(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(3)).await;
    let wallet = wallet_of(&pool, method).await;

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "One was damaged",
        &[line(product, dec!(1))],
    )
    .await
    .expect("credit note");

    assert_eq!(note.note.total, dec!(1500.50));
    assert_eq!(current_stock(&pool, product).await, dec!(8));
    assert_eq!(balance(&pool, wallet).await, dec!(3001.00));
}

/// The return movement carries the original sale movement's unit cost, even if
/// the product's current cost changed after the sale.
#[sqlx::test]
async fn a_credit_note_carries_the_sale_movements_unit_cost_to_the_return(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    sqlx::query("UPDATE products SET cost = $2 WHERE id = $1")
        .bind(product)
        .bind(dec!(800.25))
        .execute(&pool)
        .await
        .unwrap();
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(3)).await;
    // Change the catalog cost after the sale: the return must carry the sale
    // snapshot, not the live product cost.
    sqlx::query("UPDATE products SET cost = $2 WHERE id = $1")
        .bind(product)
        .bind(dec!(999.99))
        .execute(&pool)
        .await
        .unwrap();

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "Customer changed their mind",
        &[line(product, dec!(2))],
    )
    .await
    .expect("credit note");

    let unit_cost: Option<Decimal> = sqlx::query_scalar(
        "SELECT unit_cost FROM stock_movements \
         WHERE credit_note_id = $1 AND product_id = $2 AND reason = 'return'",
    )
    .bind(note.note.id)
    .bind(product)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unit_cost, Some(dec!(800.25)));
}

/// A legacy sale movement with NULL unit cost falls back to the product's
/// current cost when the credit note is created.
#[sqlx::test]
async fn a_credit_note_falls_back_to_product_cost_when_sale_movement_cost_is_null(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(3)).await;
    let sale_unit_cost: Option<Decimal> = sqlx::query_scalar(
        "SELECT unit_cost FROM stock_movements \
         WHERE sale_id = $1 AND product_id = $2 AND reason = 'sale'",
    )
    .bind(sale)
    .bind(product)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sale_unit_cost, None);

    sqlx::query("UPDATE products SET cost = $2 WHERE id = $1")
        .bind(product)
        .bind(dec!(700.00))
        .execute(&pool)
        .await
        .unwrap();

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "Legacy return",
        &[line(product, dec!(1))],
    )
    .await
    .expect("credit note");

    let unit_cost: Option<Decimal> = sqlx::query_scalar(
        "SELECT unit_cost FROM stock_movements \
         WHERE credit_note_id = $1 AND product_id = $2 AND reason = 'return'",
    )
    .bind(note.note.id)
    .bind(product)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unit_cost, Some(dec!(700.00)));
}

// --- Reading a sale's credits ------------------------------------------

#[sqlx::test]
async fn a_charged_sale_with_no_returns_has_every_line_returnable(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let (sale, _, total) = charged_sale(&pool, actor, product, dec!(3)).await;

    let summary = credit_notes::for_sale(&pool, sale)
        .await
        .expect("credit summary");

    assert_eq!(summary.sale_id, sale);
    assert_eq!(summary.sale_total, total);
    assert_eq!(summary.refunded_total, Decimal::ZERO);
    assert!(summary.notes.is_empty());
    assert_eq!(summary.lines.len(), 1);
    assert_eq!(summary.lines[0].product_id, product);
    assert_eq!(summary.lines[0].product_name, "Flour");
    assert_eq!(summary.lines[0].quantity, dec!(3));
    assert_eq!(summary.lines[0].unit_price, dec!(1500.50));
    assert_eq!(summary.lines[0].credited_quantity, Decimal::ZERO);
    assert_eq!(summary.lines[0].returnable_quantity(), dec!(3));
}

#[sqlx::test]
async fn reading_a_sale_after_a_partial_note_shows_the_note_its_refund_and_what_is_left(
    pool: PgPool,
) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let (sale, method, total) = charged_sale(&pool, actor, product, dec!(3)).await;
    let wallet = wallet_of(&pool, method).await;

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "One was damaged",
        &[line(product, dec!(1))],
    )
    .await
    .expect("credit note");

    let summary = credit_notes::for_sale(&pool, sale)
        .await
        .expect("credit summary");

    assert_eq!(summary.sale_total, total);
    assert_eq!(summary.refunded_total, note.note.total);
    assert_eq!(summary.lines[0].credited_quantity, dec!(1));
    assert_eq!(summary.lines[0].returnable_quantity(), dec!(2));

    assert_eq!(summary.notes.len(), 1);
    let detail = &summary.notes[0];
    assert_eq!(detail.note.id, note.note.id);
    assert_eq!(detail.note.reason.as_deref(), Some("One was damaged"));
    assert_eq!(detail.note.total, dec!(1500.50));
    assert_eq!(detail.items.len(), 1);
    assert_eq!(detail.items[0].product_name, "Flour");
    assert_eq!(detail.items[0].quantity, dec!(1));
    assert_eq!(detail.items[0].unit_price, dec!(1500.50));
    assert_eq!(detail.refunds.len(), 1);
    assert_eq!(detail.refunds[0].wallet_id, wallet);
    assert_eq!(detail.refunds[0].wallet_name, "Caja");
    assert_eq!(detail.refunds[0].payment_method_name, "Cash");
    assert_eq!(detail.refunds[0].amount, dec!(1500.50));
}

#[sqlx::test]
async fn notes_and_their_items_are_read_in_a_stable_order(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let zucchini = seed_product(&pool, "Zucchini", dec!(10)).await;
    let apple = seed_product(&pool, "Apple", dec!(20)).await;
    stock(&pool, actor, zucchini, dec!(10)).await;
    stock(&pool, actor, apple, dec!(10)).await;

    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, zucchini, dec!(2))
        .await
        .expect("zucchini");
    sales::add_item(&pool, sale, apple, dec!(2))
        .await
        .expect("apple");
    let total = sales::get(&pool, sale).await.expect("sale").total();
    sales::complete(
        &pool,
        sale,
        actor,
        &[SalePaymentInput {
            payment_method_id: cash(&pool).await,
            amount: total,
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect("charge");

    for reason in ["First visit", "Second visit"] {
        credit_notes::create(
            &pool,
            sale,
            actor,
            reason,
            &[line(zucchini, dec!(1)), line(apple, dec!(1))],
        )
        .await
        .expect("credit note");
    }

    let summary = credit_notes::for_sale(&pool, sale)
        .await
        .expect("credit summary");
    let reasons: Vec<Option<&str>> = summary
        .notes
        .iter()
        .map(|detail| detail.note.reason.as_deref())
        .collect();
    assert_eq!(reasons, vec![Some("First visit"), Some("Second visit")]);
    // `credit_note_items` has no timestamp: product name is the stable order.
    for detail in &summary.notes {
        let names: Vec<&str> = detail
            .items
            .iter()
            .map(|item| item.product_name.as_str())
            .collect();
        assert_eq!(names, vec!["Apple", "Zucchini"]);
    }
    assert_eq!(summary.refunded_total, dec!(60.00));
}

#[sqlx::test]
async fn a_sale_without_a_stored_total_reports_the_computed_lines_total(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    assign_gram_unit(&pool, product).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, draft, product, dec!(2.5))
        .await
        .expect("item");
    // A draft need not have a frozen total yet.
    sqlx::query("UPDATE sales SET total = NULL WHERE id = $1")
        .bind(draft)
        .execute(&pool)
        .await
        .expect("clear the stored total");

    let summary = credit_notes::for_sale(&pool, draft)
        .await
        .expect("credit summary");
    assert_eq!(summary.sale_total, dec!(3751.25));
}

#[sqlx::test]
async fn a_sale_can_be_returned_in_two_notes_until_nothing_is_left(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(3)).await;
    let wallet = wallet_of(&pool, method).await;

    credit_notes::create(&pool, sale, actor, "First visit", &[line(product, dec!(1))])
        .await
        .expect("first note");
    credit_notes::create(
        &pool,
        sale,
        actor,
        "Second visit",
        &[line(product, dec!(2))],
    )
    .await
    .expect("second note");

    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(balance(&pool, wallet).await, Decimal::ZERO);
    assert_eq!(note_count(&pool, sale).await, 2);

    // Nothing is left: the third attempt is a conflict that names the zero.
    let err = credit_notes::create(&pool, sale, actor, "Third visit", &[line(product, dec!(1))])
        .await
        .expect_err("nothing left to return");
    assert!(
        matches!(
            err,
            CreditNotesError::ExceedsReturnable { available, .. } if available == Decimal::ZERO
        ),
        "unexpected error: {err}"
    );

    assert_eq!(note_count(&pool, sale).await, 2);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
}

// --- Rejections leave nothing -------------------------------------------

#[sqlx::test]
async fn returning_more_than_was_sold_writes_nothing(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(3)).await;
    let wallet = wallet_of(&pool, method).await;

    let err = credit_notes::create(&pool, sale, actor, "Too much", &[line(product, dec!(4))])
        .await
        .expect_err("more than sold");
    assert!(
        matches!(
            err,
            CreditNotesError::ExceedsReturnable { available, requested, .. }
                if available == dec!(3) && requested == dec!(4)
        ),
        "unexpected error: {err}"
    );

    assert_eq!(note_count(&pool, sale).await, 0);
    assert_eq!(return_movement_count(&pool, product).await, 0);
    assert_eq!(current_stock(&pool, product).await, dec!(7));
    assert_eq!(balance(&pool, wallet).await, dec!(4501.50));
}

#[sqlx::test]
async fn only_a_charged_sale_can_be_credited(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    // A draft has charged nothing: there is no money to give back.
    let (draft, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .expect("item");

    let err = credit_notes::create(&pool, draft, actor, "Draft", &[line(product, dec!(1))])
        .await
        .expect_err("draft");
    assert!(matches!(err, CreditNotesError::SaleNotCreditable));
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(note_count(&pool, draft).await, 0);

    // A discarded draft is physically deleted and no longer exists.
    sales::cancel(&pool, draft).await.expect("cancel");
    let err = credit_notes::create(&pool, draft, actor, "Discarded", &[line(product, dec!(1))])
        .await
        .expect_err("discarded");
    assert!(matches!(err, CreditNotesError::SaleNotFound));
    assert_eq!(note_count(&pool, draft).await, 0);
}

#[sqlx::test]
async fn an_unknown_sale_is_not_found(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;

    let err = credit_notes::create(
        &pool,
        Uuid::now_v7(),
        actor,
        "Unknown",
        &[line(product, dec!(1))],
    )
    .await
    .expect_err("unknown sale");
    assert!(matches!(err, CreditNotesError::SaleNotFound));
}

#[sqlx::test]
async fn reading_an_unknown_sale_is_not_found(pool: PgPool) {
    let err = credit_notes::for_sale(&pool, Uuid::now_v7())
        .await
        .expect_err("unknown sale");
    assert!(matches!(err, CreditNotesError::SaleNotFound));
}

#[sqlx::test]
async fn a_product_that_is_not_in_the_sale_is_rejected(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let sold = seed_product(&pool, "Flour", dec!(100)).await;
    let other = seed_product(&pool, "Sugar", dec!(50)).await;
    stock(&pool, actor, sold, dec!(10)).await;
    stock(&pool, actor, other, dec!(10)).await;

    let (sale, method, _) = charged_sale(&pool, actor, sold, dec!(2)).await;
    let wallet = wallet_of(&pool, method).await;

    let err = credit_notes::create(&pool, sale, actor, "Wrong product", &[line(other, dec!(1))])
        .await
        .expect_err("not a line of the sale");
    assert!(matches!(err, CreditNotesError::ProductNotInSale));

    assert_eq!(note_count(&pool, sale).await, 0);
    assert_eq!(current_stock(&pool, other).await, dec!(10));
    assert_eq!(current_stock(&pool, sold).await, dec!(8));
    assert_eq!(balance(&pool, wallet).await, dec!(200.00));
}

#[sqlx::test]
async fn a_note_needs_a_line_and_a_clean_quantity(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(2)).await;
    let one = ReturnLine {
        product_id: product,
        quantity: dec!(1),
    };
    let long_reason = "x".repeat(201);

    // Each case names the rule it breaks; every one must cost no write.
    let cases: Vec<(&str, Vec<ReturnLine>, CreditNotesError)> = vec![
        (
            long_reason.as_str(),
            vec![one],
            CreditNotesError::ReasonTooLong,
        ),
        ("No lines", Vec::new(), CreditNotesError::Empty),
        (
            "Zero",
            vec![line(product, Decimal::ZERO)],
            CreditNotesError::QuantityNotPositive,
        ),
        (
            "Too precise",
            vec![line(product, dec!(1.0005))],
            CreditNotesError::QuantityPrecision,
        ),
        ("Twice", vec![one, one], CreditNotesError::DuplicateProduct),
    ];

    for (reason, lines, expected) in cases {
        let err = credit_notes::create(&pool, sale, actor, reason, &lines)
            .await
            .expect_err("invalid request");
        assert_eq!(
            std::mem::discriminant(&err),
            std::mem::discriminant(&expected),
            "{reason:?} produced {err}"
        );
    }

    // Nothing was written by any of the five rejections.
    assert_eq!(note_count(&pool, sale).await, 0);
    assert_eq!(return_movement_count(&pool, product).await, 0);
    assert_eq!(current_stock(&pool, product).await, dec!(8));
}

#[sqlx::test]
async fn a_note_without_a_reason_is_issued(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(2)).await;

    // The reason is optional: a blank one (and, at the HTTP boundary, an
    // omitted one) issues the note exactly like a written one.
    let created = credit_notes::create(&pool, sale, actor, "   ", &[line(product, dec!(1))])
        .await
        .expect("a note needs no reason");
    assert!(created.detail.note.reason.is_none());
    assert_eq!(created.detail.note.total, dec!(100.00));
    assert_eq!(note_count(&pool, sale).await, 1);
    assert_eq!(current_stock(&pool, product).await, dec!(9));

    // Read back: the stored note carries no reason, not an empty string.
    let summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(summary.notes.len(), 1);
    assert!(summary.notes[0].note.reason.is_none());
}

// --- The money goes back the way it came ---------------------------------

#[sqlx::test]
async fn a_cash_and_card_sale_refunds_both_wallets_in_proportion(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let cash_method = cash(&pool).await;
    let cash_wallet = wallet_of(&pool, cash_method).await;

    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Bank".to_string(),
        },
    )
    .await
    .expect("wallet");
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .expect("method");

    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, product, dec!(3))
        .await
        .expect("item");
    sales::complete(
        &pool,
        sale,
        actor,
        &[
            SalePaymentInput {
                payment_method_id: cash_method,
                amount: dec!(100),
                reference_number: None,
                note: None,
            },
            SalePaymentInput {
                payment_method_id: card_method,
                amount: dec!(200),
                reference_number: None,
                note: None,
            },
        ],
    )
    .await
    .expect("charge");

    // One unit comes back: a third of the money, in the same proportion it
    // entered. 33.33 leaves cash, 66.67 leaves the bank.
    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "One returned",
        &[line(product, dec!(1))],
    )
    .await
    .expect("credit note");

    assert_eq!(note.note.total, dec!(100.00));
    assert_eq!(note.refunds.len(), 2);
    assert_eq!(note.refunds[0].wallet_id, cash_wallet);
    assert_eq!(note.refunds[0].amount, dec!(33.33));
    assert_eq!(note.refunds[1].wallet_id, card_wallet);
    assert_eq!(note.refunds[1].amount, dec!(66.67));
    assert_eq!(
        note.refunds
            .iter()
            .map(|refund| refund.amount)
            .sum::<Decimal>(),
        dec!(100.00)
    );

    assert_eq!(balance(&pool, cash_wallet).await, dec!(66.67));
    assert_eq!(balance(&pool, card_wallet).await, dec!(133.33));
}

#[sqlx::test]
async fn a_refund_keeps_the_sale_and_the_method_on_the_ledger(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(2)).await;

    let note = credit_notes::create(&pool, sale, actor, "Returned", &[line(product, dec!(1))])
        .await
        .expect("credit note");

    let row = sqlx::query_as::<_, (Uuid, Option<Uuid>, Option<String>)>(
        "SELECT cn.sale_id, jl.payment_method_id, je.note
         FROM journal_lines jl
         JOIN journal_entries je ON je.id = jl.entry_id
         JOIN credit_notes cn ON cn.id = je.credit_note_id
         WHERE je.entry_type = 'credit_note' AND jl.line_kind = 'cash_leg'",
    )
    .fetch_one(&pool)
    .await
    .expect("refund movement");

    assert_eq!(row.0, sale);
    assert_eq!(row.1, Some(method));
    let label = row.2.expect("label");
    assert!(label.contains(&note.note.id.to_string()), "label: {label}");
    assert!(label.contains("Returned"), "label: {label}");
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

// --- The refund link ----------------------------------------------------

#[sqlx::test]
async fn every_refund_movement_names_the_note_that_caused_it(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let cash_method = cash(&pool).await;
    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Bank".to_string(),
        },
    )
    .await
    .expect("wallet");
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .expect("method");

    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, product, dec!(2))
        .await
        .expect("item");
    sales::complete(
        &pool,
        sale,
        actor,
        &[
            SalePaymentInput {
                payment_method_id: cash_method,
                amount: dec!(50),
                reference_number: None,
                note: None,
            },
            SalePaymentInput {
                payment_method_id: card_method,
                amount: dec!(150),
                reference_number: None,
                note: None,
            },
        ],
    )
    .await
    .expect("charge");

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "One returned",
        &[line(product, dec!(1))],
    )
    .await
    .expect("credit note");

    let links: Vec<Option<Uuid>> = sqlx::query_scalar(
        "SELECT je.credit_note_id
         FROM journal_lines jl
         JOIN journal_entries je ON je.id = jl.entry_id
         WHERE je.entry_type = 'credit_note' AND jl.line_kind = 'cash_leg'",
    )
    .fetch_all(&pool)
    .await
    .expect("refund links");
    assert_eq!(links, vec![Some(note.note.id), Some(note.note.id)]);

    let payments_with_a_note: i64 = sqlx::query_scalar(
        "SELECT count(*)
         FROM journal_entries je
         JOIN journal_lines jl ON jl.entry_id = je.id
         WHERE je.entry_type = 'sale_completion' AND je.credit_note_id IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(payments_with_a_note, 0);
}

#[sqlx::test]
async fn a_sale_refund_without_a_note_is_rejected_by_the_database(pool: PgPool) {
    let actor = seed_user(&pool).await;

    // Raw SQL on purpose: a credit_note entry without its typed
    // credit_note_id is rejected by journal_entries_source_matches_type.
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'credit_note', $2)",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("a credit_note entry without a credit_note_id");

    let db_err = err.as_database_error().expect("database error");
    assert_eq!(
        db_err.constraint(),
        Some("journal_entries_source_matches_type")
    );
}

#[sqlx::test]
async fn a_non_credit_note_entry_cannot_name_a_credit_note(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(2)).await;
    let (sale, _method, _) = charged_sale(&pool, actor, product, dec!(1)).await;
    let note = credit_notes::create(&pool, sale, actor, "Returned", &[line(product, dec!(1))])
        .await
        .expect("credit note");

    // Raw SQL: a non-document entry type cannot reference a credit note.
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, credit_note_id, created_by)
         VALUES ($1, 'expense', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(note.note.id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("an expense entry cannot name a credit note");

    let db_err = err.as_database_error().expect("database error");
    assert_eq!(
        db_err.constraint(),
        Some("journal_entries_source_matches_type")
    );
}

// --- HTTP ---------------------------------------------------------------

#[sqlx::test]
async fn http_credit_note_returns_the_document(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(2)).await;
    let cookie = login_cookie(&pool, &password).await;

    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "reason": "Broken on arrival",
                    "items": [{ "product_id": product, "quantity": "1" }],
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), axum::http::StatusCode::CREATED);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["sale_id"], sale.to_string());
    assert_eq!(json["reason"], "Broken on arrival");
    assert_eq!(json["total"], "1500.50");
    assert_eq!(json["items"][0]["quantity"], "1");
    assert_eq!(json["items"][0]["unit_price"], "1500.50");
    assert_eq!(json["refunds"][0]["wallet_name"], "Caja");
    assert_eq!(json["refunds"][0]["amount"], "1500.50");
    assert_eq!(
        json["operator"],
        serde_json::json!({ "id": actor.to_string(), "display_name": "cashier" })
    );
    assert_eq!(json["operator"].as_object().unwrap().len(), 2);

    // The movements API reports each document that originated a movement.
    let movements = app(pool.clone())
        .oneshot(
            with_session(
                "GET",
                &format!("/api/v1/products/{product}/movements"),
                &cookie,
            )
            .body(axum::body::Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(movements.into_body(), usize::MAX)
        .await
        .unwrap();
    let rows: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let rows = rows.as_array().unwrap();
    let note_id = json["id"].as_str().unwrap();
    let returned = rows
        .iter()
        .find(|row| row["reason"] == "return")
        .expect("return movement");
    assert_eq!(
        returned["source"],
        serde_json::json!({
            "kind": "credit_note",
            "id": note_id,
            "sale_id": sale.to_string(),
        })
    );
    let sold = rows
        .iter()
        .find(|row| row["reason"] == "sale")
        .expect("sale movement");
    assert_eq!(
        sold["source"],
        serde_json::json!({ "kind": "sale", "id": sale.to_string() })
    );

    // And the rejected case, over HTTP: more than was sold is a 409.
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "reason": "Too many",
                    "items": [{ "product_id": product, "quantity": "2" }],
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
}

#[sqlx::test]
async fn http_get_credit_notes_returns_the_sale_credit_summary(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(3)).await;
    let cookie = login_cookie(&pool, &password).await;
    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "Broken on arrival",
        &[line(product, dec!(1))],
    )
    .await
    .expect("credit note");

    let response = app(pool.clone())
        .oneshot(
            with_session(
                "GET",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .body(axum::body::Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["sale_id"], sale.to_string());
    assert_eq!(json["sale_total"], "4501.50");
    assert_eq!(json["refunded_total"], "1500.50");
    assert_eq!(json["items"][0]["product_id"], product.to_string());
    assert_eq!(json["items"][0]["product_name"], "Flour");
    assert_eq!(json["items"][0]["quantity"], "3");
    assert_eq!(json["items"][0]["unit_price"], "1500.50");
    assert_eq!(json["items"][0]["credited_quantity"], "1");
    assert_eq!(json["items"][0]["returnable_quantity"], "2");
    assert_eq!(json["credit_notes"].as_array().unwrap().len(), 1);
    assert_eq!(json["credit_notes"][0]["id"], note.note.id.to_string());
    assert_eq!(json["credit_notes"][0]["reason"], "Broken on arrival");
    assert_eq!(json["credit_notes"][0]["total"], "1500.50");
    assert!(json["credit_notes"][0]["created_at"].is_string());
    assert_eq!(json["credit_notes"][0]["items"][0]["quantity"], "1");
    assert_eq!(json["credit_notes"][0]["refunds"][0]["wallet_name"], "Caja");
    assert_eq!(json["credit_notes"][0]["refunds"][0]["amount"], "1500.50");

    let response = app(pool.clone())
        .oneshot(
            with_session(
                "GET",
                &format!("/api/v1/sales/{}/credit-notes", Uuid::now_v7()),
                &cookie,
            )
            .body(axum::body::Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
}

// --- Review follow-ups --------------------------------------------------

#[sqlx::test]
async fn concurrent_creates_for_the_last_unit_commit_exactly_once(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(1)).await;
    let wallet = wallet_of(&pool, method).await;

    let first_line = [line(product, dec!(1))];
    let second_line = [line(product, dec!(1))];
    let first = credit_notes::create(&pool, sale, actor, "First cashier", &first_line);
    let second = credit_notes::create(&pool, sale, actor, "Second cashier", &second_line);
    let (first, second) = tokio::join!(first, second);

    let mut issued = Vec::new();
    for result in [first, second] {
        match result {
            Ok(note) => issued.push(note),
            Err(CreditNotesError::ExceedsReturnable { available, .. }) => {
                assert_eq!(available, Decimal::ZERO);
            }
            Err(err) => panic!("unexpected error: {err}"),
        }
    }
    assert_eq!(issued.len(), 1);

    assert_eq!(note_count(&pool, sale).await, 1);
    assert_eq!(return_movement_count(&pool, product).await, 1);
    let refunds = refund_count(&pool, sale).await;
    assert_eq!(refunds, 1);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(balance(&pool, wallet).await, Decimal::ZERO);
}

#[sqlx::test]
async fn a_fractional_quantity_returns_a_consistent_amount(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(3.00)).await;
    assign_gram_unit(&pool, product).await;
    stock(&pool, actor, product, dec!(1)).await;

    // 0.333 * 3.00 = 0.999, rounded to the cent the sale charges 1.00.
    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, product, dec!(0.333))
        .await
        .expect("item");
    sales::complete(
        &pool,
        sale,
        actor,
        &[SalePaymentInput {
            payment_method_id: cash(&pool).await,
            amount: dec!(1.00),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect("charge");

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "Fractional return",
        &[line(product, dec!(0.333))],
    )
    .await
    .expect("credit note");

    let refunded = note
        .refunds
        .iter()
        .map(|refund| refund.amount)
        .sum::<Decimal>();
    assert_eq!(refunded, note.note.total);
    assert_eq!(format!("{:.2}", note.note.total), "1.00");
    assert_eq!(format!("{:.2}", refunded), "1.00");
    assert_eq!(format!("{:.2}", note.items[0].subtotal()), "1.00");
    assert_eq!(current_stock(&pool, product).await, dec!(1));
}

#[sqlx::test]
async fn http_credit_note_reports_not_found_and_unprocessable(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(5)).await;
    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(2)).await;
    let cookie = login_cookie(&pool, &password).await;

    let valid_line = serde_json::json!({ "product_id": product, "quantity": "1" });
    let cases = [
        (
            format!("/api/v1/sales/{}/credit-notes", Uuid::now_v7()),
            serde_json::json!({ "reason": "Broken", "items": [valid_line.clone()] }),
            axum::http::StatusCode::NOT_FOUND,
        ),
        (
            format!("/api/v1/sales/{sale}/credit-notes"),
            serde_json::json!({
                "reason": "Broken",
                "items": [{ "product_id": product, "quantity": "0" }]
            }),
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ];

    for (uri, body, expected) in cases {
        let response = app(pool.clone())
            .oneshot(
                with_session("POST", &uri, &cookie)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{uri} -> {body}");
    }
    assert_eq!(note_count(&pool, sale).await, 0);

    // The reason is optional over HTTP too: omitted or blank both issue the
    // note, and the document reports no reason.
    for body in [
        serde_json::json!({ "items": [valid_line.clone()] }),
        serde_json::json!({ "reason": "   ", "items": [valid_line.clone()] }),
    ] {
        let response = app(pool.clone())
            .oneshot(
                with_session(
                    "POST",
                    &format!("/api/v1/sales/{sale}/credit-notes"),
                    &cookie,
                )
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::CREATED, "{body}");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let created: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(created["reason"].is_null(), "{created}");
    }
    assert_eq!(note_count(&pool, sale).await, 2);
}

#[sqlx::test]
async fn the_cumulative_refund_cannot_exceed_the_sale_total(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(33.33)).await;
    assign_gram_unit(&pool, product).await;
    stock(&pool, actor, product, dec!(1)).await;

    // 0.02 * 33.33 = 0.6666, rounded to the cent the sale charges 0.67.
    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, product, dec!(0.02))
        .await
        .expect("item");
    let method = cash(&pool).await;
    sales::complete(
        &pool,
        sale,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(0.67),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect("charge");
    let wallet = wallet_of(&pool, method).await;
    let starting_balance = balance(&pool, wallet).await;

    // Each 0.002-unit note is worth 0.07 after rounding: per-note rounding
    // could push the refunds past what the sale charged, and the cap must be
    // the wall. Nine notes refund 0.63; a tenth would reach 0.70 on a 0.67
    // sale. The loop stays bounded no matter what the numbers become.
    let mut refunded = Decimal::ZERO;
    let mut accepted = 0;
    while refunded + dec!(0.07) <= dec!(0.67) && accepted < 10 {
        let note = credit_notes::create(
            &pool,
            sale,
            actor,
            "Piece by piece",
            &[line(product, dec!(0.002))],
        )
        .await
        .expect("still under the sale total");
        refunded += note.note.total;
        accepted += 1;
    }
    assert_eq!(accepted, 9);
    assert_eq!(refunded, dec!(0.63));

    let stock_before_rejection = current_stock(&pool, product).await;

    // The note that would cross the line is refused by name.
    let err = credit_notes::create(
        &pool,
        sale,
        actor,
        "One too many",
        &[line(product, dec!(0.002))],
    )
    .await
    .expect_err("over the sale total");
    assert!(
        matches!(err, CreditNotesError::RefundExceedsSale { .. }),
        "unexpected error: {err}"
    );

    // Over HTTP the same rejection is a 409 whose detail names the amounts.
    let cookie = login_cookie(&pool, &password).await;
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "reason": "One too many",
                    "items": [{ "product_id": product, "quantity": "0.002" }],
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        problem["detail"],
        "the returns add up to 0.70 for a sale of 0.67: \
         only 0.04 is left to refund"
    );

    // The rejection wrote nothing, and the wallet never went below zero.
    assert_eq!(note_count(&pool, sale).await, 9);
    assert_eq!(current_stock(&pool, product).await, stock_before_rejection);
    assert_eq!(balance(&pool, wallet).await, starting_balance - refunded);
    assert!(balance(&pool, wallet).await >= Decimal::ZERO);
}

#[sqlx::test]
async fn repeating_the_idempotency_key_returns_the_same_note(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(5)).await;
    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(2)).await;
    let wallet = wallet_of(&pool, method).await;
    let charged = balance(&pool, wallet).await;

    let first = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Customer changed their mind",
        &[line(product, dec!(1))],
        Some("retry-1"),
    )
    .await
    .expect("first note");
    assert!(!first.replayed);

    // The retry is not a second return: the first note comes back untouched.
    let second = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Customer changed their mind",
        &[line(product, dec!(1))],
        Some("retry-1"),
    )
    .await
    .expect("the same note");
    assert!(second.replayed);
    assert_eq!(second.note.id, first.note.id);
    assert_eq!(second.note.total, first.note.total);

    assert_eq!(note_count(&pool, sale).await, 1);
    assert_eq!(return_movement_count(&pool, product).await, 1);
    let refunds = refund_count(&pool, sale).await;
    assert_eq!(refunds, 1);
    assert_eq!(balance(&pool, wallet).await, charged - first.note.total);

    // A different key is a different request: a fresh note.
    let third = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Damaged after all",
        &[line(product, dec!(1))],
        Some("retry-2"),
    )
    .await
    .expect("second note");
    assert!(!third.replayed);
    assert_ne!(third.note.id, first.note.id);
    assert_eq!(note_count(&pool, sale).await, 2);

    // A blank key is not an identity: rejected before anything is written.
    let blank = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Blank",
        &[line(product, dec!(1))],
        Some("   "),
    )
    .await
    .expect_err("blank key");
    assert!(matches!(blank, CreditNotesError::IdempotencyKeyMissing));

    let cookie = login_cookie(&pool, &password).await;
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "reason": "Blank",
                    "items": [{ "product_id": product, "quantity": "1" }],
                    "idempotency_key": "   "
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
}

// --- Slice-6 follow-ups -------------------------------------------------

#[sqlx::test]
async fn a_keyed_create_answers_201_then_200_over_http(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(5)).await;
    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(2)).await;
    let cookie = login_cookie(&pool, &password).await;

    let body = serde_json::json!({
        "reason": "Customer changed their mind",
        "items": [{ "product_id": product, "quantity": "1" }],
        "idempotency_key": "retry-201",
    })
    .to_string();

    // The first create issues the document: 201.
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.clone()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);
    let first: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(first["id"].is_string(), "no note id in {first}");

    // The retry is not a second document: 200 with the same id, so a client
    // that lost the first response can safely resend.
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let replay: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();

    assert_eq!(replay["id"], first["id"]);
    assert_eq!(note_count(&pool, sale).await, 1);
}

#[sqlx::test]
async fn an_over_long_key_is_rejected(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(5)).await;
    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(2)).await;

    // 100 characters is an identity; 101 is noise, and a rejected key costs
    // no query and no write.
    let err = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Over-long",
        &[line(product, dec!(1))],
        Some(&"k".repeat(101)),
    )
    .await
    .expect_err("over-long key");
    assert!(matches!(err, CreditNotesError::IdempotencyKeyTooLong));
    assert_eq!(note_count(&pool, sale).await, 0);

    // Over HTTP the same rejection is a 422.
    let cookie = login_cookie(&pool, &password).await;
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "reason": "Over-long",
                    "items": [{ "product_id": product, "quantity": "1" }],
                    "idempotency_key": "k".repeat(101),
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(note_count(&pool, sale).await, 0);
}

#[sqlx::test]
async fn two_concurrent_keyed_creates_write_one_note(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    // Slack: three units sold, one comes back, so the loser of the race is a
    // replay, never a quantity conflict.
    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(3)).await;
    let wallet = wallet_of(&pool, method).await;
    let charged = balance(&pool, wallet).await;

    let first_line = [line(product, dec!(1))];
    let second_line = [line(product, dec!(1))];
    let first = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Two cashiers, one key",
        &first_line,
        Some("race-key"),
    );
    let second = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Two cashiers, one key",
        &second_line,
        Some("race-key"),
    );
    let (first, second) = tokio::join!(first, second);

    // Both callers get an answer, and it is the same document.
    let first = first.expect("first create");
    let second = second.expect("second create");
    assert_eq!(first.note.id, second.note.id);
    let fresh = [first, second].iter().filter(|note| !note.replayed).count();
    assert_eq!(fresh, 1, "exactly one of the two writes the note");

    // One note row, one stock movement, one refund row: the money moved once.
    assert_eq!(note_count(&pool, sale).await, 1);
    assert_eq!(return_movement_count(&pool, product).await, 1);
    let refunds = refund_count(&pool, sale).await;
    assert_eq!(refunds, 1);
    assert_eq!(balance(&pool, wallet).await, charged - dec!(100.00));
}

#[sqlx::test]
async fn a_fractional_sale_discloses_the_money_allowance(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(33.33)).await;
    assign_gram_unit(&pool, product).await;
    stock(&pool, actor, product, dec!(1)).await;

    // 0.02 units at 33.33 charge 0.67 after cent rounding.
    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, product, dec!(0.02))
        .await
        .expect("item");
    let method = cash(&pool).await;
    sales::complete(
        &pool,
        sale,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(0.67),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect("charge");
    let wallet = wallet_of(&pool, method).await;
    let charged = balance(&pool, wallet).await;

    // Each 0.002-unit note refunds 0.07 after rounding. Issue them until the
    // next one would cross the money cap: nine land, 0.63 out of 0.67.
    let mut refunded = Decimal::ZERO;
    let mut accepted = 0;
    while refunded + dec!(0.07) <= dec!(0.67) && accepted < 10 {
        credit_notes::create(
            &pool,
            sale,
            actor,
            "Piece by piece",
            &[line(product, dec!(0.002))],
        )
        .await
        .expect("still under the sale total");
        refunded += dec!(0.07);
        accepted += 1;
    }
    assert_eq!(accepted, 9);
    assert_eq!(refunded, dec!(0.63));

    // The read endpoint discloses the same allowance create enforces — and
    // the quantity budget is NOT exhausted: 0.002 units remain returnable
    // against 0.04 of money, while the natural next note is worth 0.07.
    let summary = credit_notes::for_sale(&pool, sale)
        .await
        .expect("credit summary");
    assert_eq!(summary.sale_total, dec!(0.67));
    assert_eq!(summary.refunded_total, dec!(0.63));
    assert_eq!(summary.refundable_total, dec!(0.04));
    assert_eq!(summary.lines[0].returnable_quantity(), dec!(0.002));

    let cookie = login_cookie(&pool, &password).await;
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "GET",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .body(axum::body::Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(json["sale_total"], "0.67");
    assert_eq!(json["refunded_total"], "0.63");
    assert_eq!(json["refundable_total"], "0.04");

    let stock_before = current_stock(&pool, product).await;
    let balance_before = balance(&pool, wallet).await;

    // The note that crosses the allowance is refused, by name, and writes
    // neither stock nor money.
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "reason": "One too many",
                    "items": [{ "product_id": product, "quantity": "0.002" }],
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    let problem: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        problem["detail"],
        "the returns add up to 0.70 for a sale of 0.67: only 0.04 is left to refund"
    );

    assert_eq!(note_count(&pool, sale).await, 9);
    assert_eq!(current_stock(&pool, product).await, stock_before);
    assert_eq!(balance(&pool, wallet).await, balance_before);
    assert_eq!(balance(&pool, wallet).await, dec!(0.04));
    assert_eq!(charged - refunded, dec!(0.04));
}

// --- T9: the T8 advisories ----------------------------------------------

#[sqlx::test]
async fn a_key_of_exactly_one_hundred_characters_is_accepted_and_replays(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(5)).await;
    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(2)).await;

    // 100 characters is the boundary of an identity, and the server trims
    // before it measures: padding is not part of the length and not part of
    // the identity.
    let exact = "k".repeat(100);
    let padded = format!(" {exact} ");

    let first = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Boundary key",
        &[line(product, dec!(1))],
        Some(&exact),
    )
    .await
    .expect("a 100-character key is accepted");
    assert!(!first.replayed);

    // The retry with the same key replays: the same note, not a second one.
    let second = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Boundary key",
        &[line(product, dec!(1))],
        Some(&exact),
    )
    .await
    .expect("the boundary key replays");
    assert!(second.replayed);
    assert_eq!(second.note.id, first.note.id);

    // A key with padding that trims to 100 characters is the same identity:
    // accepted, never measured as a 102-character over-long key.
    let third = credit_notes::create_with_idempotency(
        &pool,
        sale,
        actor,
        "Boundary key",
        &[line(product, dec!(1))],
        Some(&padded),
    )
    .await
    .expect("the padded key is trimmed, not rejected");
    assert!(third.replayed);
    assert_eq!(third.note.id, first.note.id);

    // One note, one return: none of the retries wrote anything.
    assert_eq!(note_count(&pool, sale).await, 1);
    assert_eq!(return_movement_count(&pool, product).await, 1);
}

#[sqlx::test]
async fn a_keyed_create_needs_one_pool_connection(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(5)).await;
    // Charge with the normal pool first: it may use as many connections as
    // it likes.
    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(2)).await;
    let wallet = wallet_of(&pool, method).await;
    let charged = balance(&pool, wallet).await;

    // A pool that can hand out exactly one connection. A keyed create that
    // needed a second checkout while holding the first would stall here until
    // the acquire timeout; success under the default timeout is the proof.
    // No sleeps: the assertions themselves are the clock.
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("one-connection pool");

    let first = credit_notes::create_with_idempotency(
        &one,
        sale,
        actor,
        "One connection is enough",
        &[line(product, dec!(1))],
        Some("single-connection"),
    )
    .await
    .expect("a keyed create holds exactly one connection");
    assert!(!first.replayed);

    // The replay takes the same single-connection path: the pre-check reads
    // through the open transaction, not a second checkout.
    let second = credit_notes::create_with_idempotency(
        &one,
        sale,
        actor,
        "One connection is enough",
        &[line(product, dec!(1))],
        Some("single-connection"),
    )
    .await
    .expect("the replay needs no second connection");
    assert!(second.replayed);
    assert_eq!(second.note.id, first.note.id);

    one.close().await;

    // Both calls together wrote one note and moved the money once.
    assert_eq!(note_count(&pool, sale).await, 1);
    assert_eq!(return_movement_count(&pool, product).await, 1);
    assert_eq!(balance(&pool, wallet).await, charged - dec!(100.00));
}

// --- T6: debt is cancelled before cash is refunded ----------------------

/// A customer, the way the ledger's own tests seed one: the registry's rule
/// is not what these tests exercise.
async fn seed_customer(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin tx");
    let ledger_account_id = organox::ledger::repository::create_account(
        &mut tx,
        organox::ledger::model::LedgerAccountKind::CustomerAr,
    )
    .await
    .expect("customer ledger account");
    sqlx::query("INSERT INTO customers (id, name, ledger_account_id) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(name)
        .bind(ledger_account_id)
        .execute(&mut *tx)
        .await
        .expect("customer");
    tx.commit().await.expect("commit customer");
    id
}

/// One authenticated POST with a JSON body, over the real router.
async fn post_json(
    pool: &PgPool,
    cookie: &str,
    uri: String,
    body: serde_json::Value,
) -> (axum::http::StatusCode, serde_json::Value) {
    use tower::ServiceExt;

    let response = app(pool.clone())
        .oneshot(
            with_session("POST", &uri, cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// Issue a credit note over HTTP: `quantity` units of `product` come back.
async fn note_http(
    pool: &PgPool,
    cookie: &str,
    sale: Uuid,
    product: Uuid,
    quantity: Decimal,
) -> (axum::http::StatusCode, serde_json::Value) {
    post_json(
        pool,
        cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        serde_json::json!({
            "reason": "Customer changed their mind",
            "items": [{ "product_id": product, "quantity": quantity.to_string() }],
        }),
    )
    .await
}

/// Collect money against a customer's account over HTTP, optionally paying
/// one sale with it.
async fn collect_http(
    pool: &PgPool,
    cookie: &str,
    customer: Uuid,
    method: Uuid,
    amount: &str,
    allocation: Option<(Uuid, &str)>,
) -> (axum::http::StatusCode, serde_json::Value) {
    let allocations: Vec<serde_json::Value> = allocation
        .map(|(sale_id, amount)| serde_json::json!({ "sale_id": sale_id, "amount": amount }))
        .into_iter()
        .collect();
    post_json(
        pool,
        cookie,
        format!("/api/v1/customers/{customer}/receipts"),
        serde_json::json!({
            "payment_method_id": method,
            "amount": amount,
            "allocations": allocations,
        }),
    )
    .await
}

/// A completed sale of `quantity` units of `product` to `customer`, with
/// `at_till` collected by `method` and the rest charged to the account.
/// No customer and `at_till == total` is the plain cash sale of every older
/// test; no method and `at_till == 0` is a sale taken wholly on account.
async fn sale_part_on_account(
    pool: &PgPool,
    actor: Uuid,
    product: Uuid,
    quantity: Decimal,
    customer: Option<Uuid>,
    method: Option<Uuid>,
    at_till: Decimal,
) -> Uuid {
    let (sale, _) = sales::open_draft(pool, actor).await.expect("draft");
    sales::add_item(pool, sale, product, quantity)
        .await
        .expect("item");
    if let Some(customer) = customer {
        sales::set_customer(pool, sale, Some(customer))
            .await
            .expect("customer");
    }
    let total = sales::get(pool, sale).await.expect("sale").total();
    let payments = method
        .map(|method| {
            vec![SalePaymentInput {
                payment_method_id: method,
                amount: at_till,
                reference_number: None,
                note: None,
            }]
        })
        .unwrap_or_default();
    sales::complete_with_on_account(pool, sale, actor, &payments, total - at_till)
        .await
        .expect("charge");
    sale
}

/// How many wallet refund lines one sale has written.
async fn refund_count(pool: &PgPool, sale: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM journal_lines jl
         JOIN journal_entries je ON je.id = jl.entry_id
         JOIN credit_notes cn ON cn.id = je.credit_note_id
         WHERE je.entry_type = 'credit_note'
           AND jl.line_kind = 'cash_leg'
           AND cn.sale_id = $1",
    )
    .bind(sale)
    .fetch_one(pool)
    .await
    .expect("refund count")
}

#[sqlx::test]
async fn a_note_on_an_unpaid_credit_sale_only_cancels_debt(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    stock(&pool, actor, product, dec!(10)).await;

    // A sale of 100 taken entirely on account: nothing at the till, all debt.
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(10),
        Some(customer),
        None,
        Decimal::ZERO,
    )
    .await;
    let cookie = login_cookie(&pool, &password).await;

    let (status, body) = note_http(&pool, &cookie, sale, product, dec!(6)).await;

    // The note is taken, and its whole value cancels debt: no wallet ever
    // collected any money for this sale, so none may hand any back.
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(body["total"], "60.00");
    assert!(
        body["refunds"].as_array().expect("refunds").is_empty(),
        "an unpaid credit sale refunded cash: {body}"
    );

    // The sale keeps owing the remaining 40 on the ledger's own definition.
    let owed = ledger::outstanding_by_sale(&pool, customer)
        .await
        .expect("outstanding");
    assert_eq!(owed.len(), 1);
    assert_eq!(owed[0].sale_id, sale);
    assert_eq!(owed[0].outstanding, dec!(40.00));

    // No wallet movement was written at all.
    let movements: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM journal_lines WHERE line_kind = 'cash_leg'")
            .fetch_one(&pool)
            .await
            .expect("movement count");
    assert_eq!(movements, 0);

    // And the two books agree: 40 of debt, 40 of balance, nothing else.
    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(40.00));
    assert_eq!(position.outstanding_total, dec!(40.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_note_cancels_debt_before_refunding_cash(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let wallet = wallet_of(&pool, method).await;

    // 40 at the till, 60 on the account.
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(10),
        Some(customer),
        Some(method),
        dec!(40.00),
    )
    .await;
    assert_eq!(balance(&pool, wallet).await, dec!(40.00));
    let cookie = login_cookie(&pool, &password).await;

    // A note of 80: the 60 of debt go first, only 20 leave the wallet.
    let (status, body) = note_http(&pool, &cookie, sale, product, dec!(8)).await;

    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(body["total"], "80.00");
    assert_eq!(body["refunds"].as_array().expect("refunds").len(), 1);
    assert_eq!(body["refunds"][0]["wallet_name"], "Caja");
    assert_eq!(body["refunds"][0]["amount"], "20.00");

    // The wallet that collected 40 gave back only the cash part of the note.
    assert_eq!(balance(&pool, wallet).await, dec!(20.00));

    // The debt is gone: the ledger carries the 60 as a cancellation.
    let owed = ledger::outstanding_by_sale(&pool, customer)
        .await
        .expect("outstanding");
    assert!(owed.is_empty());
    let cancelled: Decimal = sqlx::query_scalar!(
        r#"SELECT COALESCE(SUM(la.amount), 0) AS "cancelled!: Decimal"
           FROM ledger_allocations la
           JOIN journal_lines src ON src.id = la.source_line_id
           JOIN journal_lines tgt ON tgt.id = la.target_line_id
           JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
           WHERE src.line_kind = 'return_credit'
             AND tgt.line_kind = 'charge'
             AND tgt_je.sale_id = $1"#,
        sale
    )
    .fetch_one(&pool)
    .await
    .expect("cancellation");
    assert_eq!(cancelled, dec!(60.00));

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
    assert!(position.is_consistent());

    // One refund movement through the till's own method, and nothing else.
    assert_eq!(refund_count(&pool, sale).await, 1);
}

#[sqlx::test]
async fn a_note_refunds_only_the_money_actually_collected(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let cash_method = cash(&pool).await;
    let till_wallet = wallet_of(&pool, cash_method).await;
    let bank_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Bank".to_string(),
        },
    )
    .await
    .expect("wallet");
    let bank_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: bank_wallet,
        },
    )
    .await
    .expect("method");

    // 40 at the till, 60 on the account.
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(10),
        Some(customer),
        Some(cash_method),
        dec!(40.00),
    )
    .await;
    let cookie = login_cookie(&pool, &password).await;

    // The customer pays the 60 later, by a collection allocated to the sale.
    let (status, _) = collect_http(
        &pool,
        &cookie,
        customer,
        bank_method,
        "60.00",
        Some((sale, "60.00")),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(balance(&pool, bank_wallet).await, dec!(60.00));

    // A note for the whole sale: the collection already paid the debt, so
    // nothing is cancelled; the 100 is refunded by the tenders that
    // collected it — the till's 40 and the collection's 60.
    let (status, body) = note_http(&pool, &cookie, sale, product, dec!(10)).await;

    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(body["total"], "100.00");
    let refunds = body["refunds"].as_array().expect("refunds");
    assert_eq!(refunds.len(), 2);
    assert_eq!(refunds[0]["wallet_name"], "Caja");
    assert_eq!(refunds[0]["amount"], "40.00");
    assert_eq!(refunds[1]["wallet_name"], "Bank");
    assert_eq!(refunds[1]["amount"], "60.00");

    // Both wallets are back to zero: every cent went back the way it came.
    assert_eq!(balance(&pool, till_wallet).await, Decimal::ZERO);
    assert_eq!(balance(&pool, bank_wallet).await, Decimal::ZERO);

    // No debt was cancelled — the collection had already paid it — and no
    // stray movement exists beyond the two refunds.
    let owed = ledger::outstanding_by_sale(&pool, customer)
        .await
        .expect("outstanding");
    assert!(owed.is_empty());
    let cancellations: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM ledger_allocations la
         JOIN journal_lines src ON src.id = la.source_line_id
         JOIN journal_lines tgt ON tgt.id = la.target_line_id
         JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
         WHERE src.line_kind = 'return_credit'
           AND tgt.line_kind = 'charge'
           AND tgt_je.sale_id = $1",
    )
    .bind(sale)
    .fetch_one(&pool)
    .await
    .expect("cancellation count");
    assert_eq!(cancellations, 0);
    assert_eq!(refund_count(&pool, sale).await, 2);

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_note_on_a_cash_sale_keeps_refunding_its_payments(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(3)).await;
    let cash_method = cash(&pool).await;
    let till_wallet = wallet_of(&pool, cash_method).await;
    let bank_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Bank".to_string(),
        },
    )
    .await
    .expect("wallet");
    let bank_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: bank_wallet,
        },
    )
    .await
    .expect("method");

    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, product, dec!(3))
        .await
        .expect("item");
    let total = sales::get(&pool, sale).await.expect("sale").total();
    sales::complete(
        &pool,
        sale,
        actor,
        &[
            SalePaymentInput {
                payment_method_id: cash_method,
                amount: dec!(100.00),
                reference_number: None,
                note: None,
            },
            SalePaymentInput {
                payment_method_id: bank_method,
                amount: dec!(200.00),
                reference_number: None,
                note: None,
            },
        ],
    )
    .await
    .expect("charge");
    assert_eq!(total, dec!(300.00));

    let cookie = login_cookie(&pool, &password).await;
    let (status, body) = note_http(&pool, &cookie, sale, product, dec!(1)).await;

    // No customer, no account: the note is pure cash, split over the
    // payments in proportion, exactly as before the account existed.
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(body["refunds"][0]["amount"], "33.33");
    assert_eq!(body["refunds"][1]["amount"], "66.67");
    assert_eq!(balance(&pool, till_wallet).await, dec!(66.67));
    assert_eq!(balance(&pool, bank_wallet).await, dec!(133.33));
    assert_eq!(refund_count(&pool, sale).await, 2);
}

#[sqlx::test]
async fn three_notes_never_refund_more_than_the_sale_charged(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    assign_gram_unit(&pool, product).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let wallet = wallet_of(&pool, method).await;

    // A fully collected cash sale of 100.
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(10),
        None,
        Some(method),
        dec!(100.00),
    )
    .await;
    let charged = balance(&pool, wallet).await;
    assert_eq!(charged, dec!(100.00));

    let cookie = login_cookie(&pool, &password).await;

    // Three notes of 33.33: each is the floor of a third of the money, and
    // the cumulative split must never invent the missing cent back.
    for _ in 0..3 {
        let (status, _) = note_http(&pool, &cookie, sale, product, dec!(3.333)).await;
        assert_eq!(status, axum::http::StatusCode::CREATED);
    }

    assert_eq!(note_count(&pool, sale).await, 3);
    // 99.99 left the wallet, never 100.00.
    assert_eq!(balance(&pool, wallet).await, dec!(0.01));
    let refunded: Decimal = sqlx::query_scalar!(
        r#"SELECT COALESCE(SUM(jl.credit), 0) AS "refunded!: Decimal"
           FROM journal_lines jl
           JOIN journal_entries je ON je.id = jl.entry_id
           JOIN credit_notes cn ON cn.id = je.credit_note_id
           WHERE je.entry_type = 'credit_note'
             AND jl.line_kind = 'cash_leg'
             AND cn.sale_id = $1"#,
        sale
    )
    .fetch_one(&pool)
    .await
    .expect("refunded");
    assert_eq!(refunded, dec!(99.99));
}

#[sqlx::test]
async fn a_note_refuses_cash_no_tender_collected(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    stock(&pool, actor, product, dec!(10)).await;

    // A completed sale whose money never reached any wallet: raw rows,
    // because the completion invariant cannot produce it — payments plus
    // on_account always equal the total, so a sale that still needs cash
    // has a tender somewhere. The refusal below is the guard for a ledger
    // that has drifted, and drift must be reported, not papered over.
    let sale = Uuid::now_v7();
    sqlx::query("INSERT INTO sales (id, status, created_by) VALUES ($1, 'draft', $2)")
        .bind(sale)
        .bind(actor)
        .execute(&pool)
        .await
        .expect("draft sale");
    sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Flour', NULL, 'unit', $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(sale)
    .bind(product)
    .bind(dec!(10))
    .bind(dec!(10.00))
    .execute(&pool)
    .await
    .expect("sale item");
    sqlx::query(
        r#"
        UPDATE sales
        SET status = 'completed', doc_number = nextval('public.sales_doc_number_seq'),
            total = $2, completed_by = $3, completed_at = now()
        WHERE id = $1
        "#,
    )
    .bind(sale)
    .bind(dec!(100.00))
    .bind(actor)
    .execute(&pool)
    .await
    .expect("complete sale");

    let cookie = login_cookie(&pool, &password).await;
    let (status, _) = note_http(&pool, &cookie, sale, product, dec!(10)).await;

    // Refused whole with 409 Conflict (never 500): cash no tender ever
    // collected cannot leave any wallet.
    assert_eq!(
        status,
        axum::http::StatusCode::CONFLICT,
        "a note owing cash with no tender must return 409 Conflict"
    );
    assert_eq!(note_count(&pool, sale).await, 0);
    assert_eq!(refund_count(&pool, sale).await, 0);
    // The goods never moved either: the whole note was refused.
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(return_movement_count(&pool, product).await, 0);
}

#[sqlx::test]
async fn concurrent_credit_note_and_receipt_allocation_do_not_deadlock(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    stock(&pool, actor, product, dec!(20)).await;
    let method = cash(&pool).await;
    let wallet = wallet_of(&pool, method).await;

    // 10 @ 10.00 = 100.00 wholly on account.
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(10),
        Some(customer),
        None,
        Decimal::ZERO,
    )
    .await;

    let cookie = login_cookie(&pool, &password).await;

    // Race 1-unit (10.00) credit notes against 10.00 customer receipt
    // allocations targeting the SAME sale. `credit_notes::repository::create`
    // locks `sales` `FOR NO KEY UPDATE` (compatible with PostgreSQL's implicit
    // `FOR KEY SHARE` FK check on `customer_account_allocations.sale_id`), so
    // both transactions serialize cleanly without an AB-BA 40P01 deadlock.
    for round in 0..4 {
        let (note_res, collect_res) = tokio::join!(
            note_http(&pool, &cookie, sale, product, dec!(1)),
            collect_http(
                &pool,
                &cookie,
                customer,
                method,
                "10.00",
                Some((sale, "10.00")),
            ),
        );

        assert_eq!(
            note_res.0,
            axum::http::StatusCode::CREATED,
            "round {round} credit note failed: {note_res:?}"
        );
        assert_eq!(
            collect_res.0,
            axum::http::StatusCode::CREATED,
            "round {round} receipt allocation failed: {collect_res:?}"
        );
    }

    assert_eq!(note_count(&pool, sale).await, 4);
    assert_eq!(current_stock(&pool, product).await, dec!(14));
    assert_eq!(balance(&pool, wallet).await, dec!(40.00));

    let owed = ledger::outstanding_by_sale(&pool, customer)
        .await
        .expect("outstanding");
    assert_eq!(owed.len(), 1);
    assert_eq!(owed[0].sale_id, sale);
    assert_eq!(owed[0].outstanding, dec!(20.00));

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(20.00));
    assert_eq!(position.available_credit, dec!(0.00));
    assert_eq!(position.outstanding_total, dec!(20.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn partial_refunds_across_three_tenders_do_not_fail_with_alabama_paradox(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Candy", dec!(0.01)).await;
    stock(&pool, actor, product, dec!(700)).await;

    let cash_method = cash(&pool).await;
    let cash_wallet = wallet_of(&pool, cash_method).await;

    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Bank".to_string(),
        },
    )
    .await
    .expect("card wallet");
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .expect("card method");

    let digital_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Digital".to_string(),
        },
    )
    .await
    .expect("digital wallet");
    let digital_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Transfer".to_string(),
            wallet_id: digital_wallet,
        },
    )
    .await
    .expect("digital method");

    // $7.00 sale paid via 3 tenders: $3.00, $3.00, $1.00.
    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, product, dec!(700))
        .await
        .expect("item");
    sales::complete(
        &pool,
        sale,
        actor,
        &[
            SalePaymentInput {
                payment_method_id: cash_method,
                amount: dec!(3.00),
                reference_number: None,
                note: None,
            },
            SalePaymentInput {
                payment_method_id: card_method,
                amount: dec!(3.00),
                reference_number: None,
                note: None,
            },
            SalePaymentInput {
                payment_method_id: digital_method,
                amount: dec!(1.00),
                reference_number: None,
                note: None,
            },
        ],
    )
    .await
    .expect("charge");

    let cookie = login_cookie(&pool, &password).await;

    // Credit Note 1 for $0.03: splits [0.01, 0.01, 0.01].
    let (status1, body1) = note_http(&pool, &cookie, sale, product, dec!(3)).await;
    assert_eq!(status1, axum::http::StatusCode::CREATED, "note 1: {body1}");
    assert_eq!(body1["total"], "0.03");
    let refunds1 = body1["refunds"].as_array().expect("refunds 1");
    let sum1: Decimal = refunds1
        .iter()
        .map(|r| r["amount"].as_str().unwrap().parse::<Decimal>().unwrap())
        .sum();
    assert_eq!(sum1, dec!(0.03));

    // Credit Note 2 for $0.01: under cumulative Largest Remainder, split(0.04)
    // is [0.02, 0.02, 0.00], making the third tender's increment -0.01 and
    // failing with HTTP 500. Allocating against remaining capacity must succeed.
    let (status2, body2) = note_http(&pool, &cookie, sale, product, dec!(1)).await;
    assert_eq!(status2, axum::http::StatusCode::CREATED, "note 2: {body2}");
    assert_eq!(body2["total"], "0.01");
    let refunds2 = body2["refunds"].as_array().expect("refunds 2");
    assert_eq!(refunds2.len(), 1);
    assert_eq!(refunds2[0]["amount"], "0.01");

    // Credit Note 3 for the remaining $6.96: drains every tender back to zero.
    let (status3, body3) = note_http(&pool, &cookie, sale, product, dec!(696)).await;
    assert_eq!(status3, axum::http::StatusCode::CREATED, "note 3: {body3}");
    assert_eq!(body3["total"], "6.96");

    assert_eq!(balance(&pool, cash_wallet).await, Decimal::ZERO);
    assert_eq!(balance(&pool, card_wallet).await, Decimal::ZERO);
    assert_eq!(balance(&pool, digital_wallet).await, Decimal::ZERO);
}

#[sqlx::test]
async fn partial_refunds_consolidate_till_and_receipt_on_same_tender_across_three_tenders(
    pool: PgPool,
) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Candy", dec!(0.01)).await;
    stock(&pool, actor, product, dec!(700)).await;

    let cash_method = cash(&pool).await;
    let cash_wallet = wallet_of(&pool, cash_method).await;

    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Bank".to_string(),
        },
    )
    .await
    .expect("card wallet");
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .expect("card method");

    let digital_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Digital".to_string(),
        },
    )
    .await
    .expect("digital wallet");
    let digital_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Transfer".to_string(),
            wallet_id: digital_wallet,
        },
    )
    .await
    .expect("digital method");

    // $7.00 sale: $1.00 Cash at till, $6.00 on account.
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(700),
        Some(customer),
        Some(cash_method),
        dec!(1.00),
    )
    .await;
    let cookie = login_cookie(&pool, &password).await;

    // Customer pays the $6.00 debt across three receipts:
    // +$2.00 Cash (bringing Cash total to $3.00), $3.00 Card, $1.00 Transfer.
    for (method, amount) in [
        (cash_method, "2.00"),
        (card_method, "3.00"),
        (digital_method, "1.00"),
    ] {
        let (status, body) = collect_http(
            &pool,
            &cookie,
            customer,
            method,
            amount,
            Some((sale, amount)),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "collect: {body}");
    }

    // Sequential partial credit notes hitting the Alabama paradox step
    // ($0.03 then $0.01), then draining the rest ($6.96).
    let (s1, b1) = note_http(&pool, &cookie, sale, product, dec!(3)).await;
    assert_eq!(s1, axum::http::StatusCode::CREATED, "note 1: {b1}");
    // Cash till + Cash receipt consolidated into one Cash tender, so 3 refunds total.
    assert_eq!(b1["refunds"].as_array().expect("refunds 1").len(), 3);

    let (s2, b2) = note_http(&pool, &cookie, sale, product, dec!(1)).await;
    assert_eq!(s2, axum::http::StatusCode::CREATED, "note 2: {b2}");

    let (s3, b3) = note_http(&pool, &cookie, sale, product, dec!(696)).await;
    assert_eq!(s3, axum::http::StatusCode::CREATED, "note 3: {b3}");

    assert_eq!(balance(&pool, cash_wallet).await, Decimal::ZERO);
    assert_eq!(balance(&pool, card_wallet).await, Decimal::ZERO);
    assert_eq!(balance(&pool, digital_wallet).await, Decimal::ZERO);
}

#[sqlx::test]
async fn credit_note_rejects_quantity_above_numeric_ceiling_with_422(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let method = cash(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(1),
        None,
        Some(method),
        dec!(10.00),
    )
    .await;
    let cookie = login_cookie(&pool, &password).await;

    let (status, _) = note_http(&pool, &cookie, sale, product, dec!(1_000_000_000)).await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test]
async fn refunded_receipt_does_not_back_future_sale_or_misroute_credit_note_refund(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(50.00)).await;
    stock(&pool, actor, product, dec!(5)).await;

    let cash_method = cash(&pool).await;
    let cash_wallet = wallet_of(&pool, cash_method).await;

    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Bank".to_string(),
        },
    )
    .await
    .expect("card wallet");
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .expect("card method");

    let cookie = login_cookie(&pool, &password).await;

    // 1. Receipt 1: $100 Cash (Wallet A), unallocated advance.
    let (status, body) = collect_http(&pool, &cookie, customer, cash_method, "100.00", None).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "receipt 1: {body}");
    assert_eq!(balance(&pool, cash_wallet).await, dec!(100.00));

    // 2. Refund $100 of unapplied credit via Cash (Wallet A).
    let response = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/customers/{customer}/credit-refunds"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "payment_method_id": cash_method,
                    "amount": "100.00",
                    "note": "Return unapplied advance",
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);
    assert_eq!(balance(&pool, cash_wallet).await, Decimal::ZERO);

    // 3. Receipt 2: $50 Card (Wallet B), unallocated advance.
    let (status, body) = collect_http(&pool, &cookie, customer, card_method, "50.00", None).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "receipt 2: {body}");
    assert_eq!(balance(&pool, card_wallet).await, dec!(50.00));

    // 4. Complete an on-account sale for $50; apply_available_credit must
    //    allocate from Receipt 2 (Card / Wallet B), never refunded Receipt 1.
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(1),
        Some(customer),
        None,
        Decimal::ZERO,
    )
    .await;

    // 5. Issue a $50 credit note on that sale — refund must leave Wallet B
    //    (Card), keeping Wallet A (Cash) untouched at $0.
    let (status, body) = note_http(&pool, &cookie, sale, product, dec!(1)).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "note: {body}");

    let refunds = body["refunds"].as_array().expect("refunds array");
    assert_eq!(refunds.len(), 1, "expected one refund leg: {body}");
    assert_eq!(
        refunds[0]["payment_method_id"].as_str(),
        Some(card_method.to_string().as_str()),
        "credit note refunded wrong payment method: {body}"
    );
    assert_eq!(balance(&pool, cash_wallet).await, Decimal::ZERO);
    assert_eq!(balance(&pool, card_wallet).await, Decimal::ZERO);
}

#[sqlx::test]
async fn credit_notes_match_per_line_half_away_from_zero_rounding_across_two_midpoint_items(
    pool: PgPool,
) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let p_a = seed_product(&pool, "Spice A", dec!(1.01)).await;
    let p_b = seed_product(&pool, "Spice B", dec!(1.01)).await;
    assign_gram_unit(&pool, p_a).await;
    assign_gram_unit(&pool, p_b).await;
    stock(&pool, actor, p_a, dec!(5)).await;
    stock(&pool, actor, p_b, dec!(5)).await;
    let method = cash(&pool).await;
    let wallet = wallet_of(&pool, method).await;

    // Two 0.500 * 1.01 = 0.505 lines -> 0.51 + 0.51 = 1.02 total.
    let (sale, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, sale, p_a, dec!(0.500))
        .await
        .unwrap();
    sales::add_item(&pool, sale, p_b, dec!(0.500))
        .await
        .unwrap();
    sales::complete(
        &pool,
        sale,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(1.02),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .unwrap();
    let cookie = login_cookie(&pool, &password).await;

    // Return both items in one credit note: subtotals 0.51 + 0.51 == note total 1.02.
    let res = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "reason": "Midpoint full return",
                    "items": [
                        { "product_id": p_a, "quantity": "0.500" },
                        { "product_id": p_b, "quantity": "0.500" }
                    ]
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::CREATED);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["items"][0]["subtotal"], "0.51");
    assert_eq!(body["items"][1]["subtotal"], "0.51");
    assert_eq!(body["total"], "1.02");
    assert_eq!(balance(&pool, wallet).await, Decimal::ZERO);
}

#[sqlx::test]
async fn customer_credit_surplus_allocates_fifo_blocks_wallet_refund_with_409_and_allows_inactive_return(
    pool: PgPool,
) {
    use organox::customer_accounts::repository as customer_accounts;
    use organox::customers::repository as customers;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Elena Symmetry").await;

    let product = seed_product(&pool, "Olive Oil", dec!(50.00)).await;
    stock(&pool, actor, product, dec!(20)).await;
    let method = cash(&pool).await;
    let wallet = wallet_of(&pool, method).await;
    let cookie = login_cookie(&pool, &password).await;

    // Sale 1: $100 on account (open debt = $100).
    let (s1, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::set_customer(&pool, s1, Some(customer))
        .await
        .unwrap();
    sales::add_item(&pool, s1, product, dec!(2)).await.unwrap();
    sales::complete_with_on_account(&pool, s1, actor, &[], dec!(100.00))
        .await
        .unwrap();

    // Sale 2: $150 paid in cash (wallet balance = $150, s2 outstanding = $0).
    let (s2, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::set_customer(&pool, s2, Some(customer))
        .await
        .unwrap();
    sales::add_item(&pool, s2, product, dec!(3)).await.unwrap();
    sales::complete_with_on_account(
        &pool,
        s2,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(150.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
    )
    .await
    .unwrap();

    // GET summary for S2 exposes full symmetry fields.
    let res = app(pool.clone())
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{s2}/credit-notes"), &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::OK);
    let summary: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(summary["sale_status"], "completed");
    assert_eq!(summary["customer_id"], customer.to_string());
    assert_eq!(summary["customer_name"], "Elena Symmetry");
    assert_eq!(summary["sale_outstanding"], "0.00");
    assert_eq!(summary["wallet_refundable_capacity"], "150.00");

    // Return S2 ($150) with surplus_mode = customer_credit:
    // - wallet untouched ($150)
    // - $100 auto-allocated FIFO to S1 (S1 outstanding -> $0)
    // - $50 remains as available_credit (balance = -$50)
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{s2}/credit-notes"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({
                        "reason": "Keep as store credit",
                        "surplus_mode": "customer_credit",
                        "items": [{ "product_id": product, "quantity": "3" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::CREATED);
    let cn: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(cn["surplus_mode"], "customer_credit");
    assert_eq!(cn["debt_cancelled"], "0.00");
    assert_eq!(cn["credit_granted"], "150.00");
    assert!(cn["refunds"].as_array().unwrap().is_empty());
    assert_eq!(balance(&pool, wallet).await, dec!(150.00));

    let pos = customer_accounts::account_position(&pool, customer)
        .await
        .unwrap();
    assert_eq!(pos.balance, dec!(-50.00));
    assert_eq!(pos.available_credit, dec!(50.00));
    assert!(pos.is_consistent());

    // Sale 3: $50 on account — auto-consumes the $50 credit_note_credit.
    let (s3, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::set_customer(&pool, s3, Some(customer))
        .await
        .unwrap();
    sales::add_item(&pool, s3, product, dec!(1)).await.unwrap();
    sales::complete_with_on_account(&pool, s3, actor, &[], dec!(50.00))
        .await
        .unwrap();

    // Returning S3 with wallet_refund MUST answer 409 Conflict (never 500)
    // because S3 was paid via credit_note_credit (zero wallet refund capacity).
    let stock_before = current_stock(&pool, product).await;
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{s3}/credit-notes"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({
                        "reason": "Try cash refund on credit-paid sale",
                        "surplus_mode": "wallet_refund",
                        "items": [{ "product_id": product, "quantity": "1" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::CONFLICT);
    assert_eq!(note_count(&pool, s3).await, 0);
    assert_eq!(current_stock(&pool, product).await, stock_before);

    // Deactivate the customer: returning S3 under customer_credit MUST still
    // succeed so the $50 can be refunded via POST /customers/{id}/credit-refunds.
    customers::deactivate_customer(&pool, customer)
        .await
        .unwrap();

    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{s3}/credit-notes"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({
                        "reason": "Inactive customer credit-paid return",
                        "surplus_mode": "customer_credit",
                        "items": [{ "product_id": product, "quantity": "1" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::CREATED);

    let res = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/customers/{customer}/credit-refunds"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "payment_method_id": method,
                    "amount": "50.00",
                    "note": "Close out deactivated customer credit"
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::CREATED);
    assert_eq!(balance(&pool, wallet).await, dec!(100.00));

    let pos = customer_accounts::account_position(&pool, customer)
        .await
        .unwrap();
    assert_eq!(pos.balance, Decimal::ZERO);
    assert_eq!(pos.available_credit, Decimal::ZERO);
    assert!(pos.is_consistent());
}

#[sqlx::test]
async fn walk_in_sale_rejects_customer_credit_with_422(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Salt", dec!(20.00)).await;
    stock(&pool, actor, product, dec!(5)).await;
    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(1)).await;
    let wallet = wallet_of(&pool, method).await;
    let cookie = login_cookie(&pool, &password).await;

    let res = app(pool.clone())
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{sale}/credit-notes"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({
                    "reason": "Walk-in cannot hold credit",
                    "surplus_mode": "customer_credit",
                    "items": [{ "product_id": product, "quantity": "1" }]
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(note_count(&pool, sale).await, 0);
    assert_eq!(balance(&pool, wallet).await, dec!(20.00));
}

#[sqlx::test]
async fn http_fractional_credit_note_line_on_whole_unit_product_is_422(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;

    let whole = seed_product(&pool, "Bottles", dec!(100)).await;
    stock(&pool, actor, whole, dec!(10)).await;
    let (sale, _, _) = charged_sale(&pool, actor, whole, dec!(2)).await;

    let (status, detail) = note_http(&pool, &cookie, sale, whole, dec!(1.5)).await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        detail["detail"].as_str().unwrap().contains("whole number"),
        "detail: {detail}"
    );
    assert_eq!(note_count(&pool, sale).await, 0);
    assert_eq!(return_movement_count(&pool, whole).await, 0);

    // The same fraction on a measured (`g`) product is accepted.
    let measured = seed_product(&pool, "Flour", dec!(100)).await;
    let g: Uuid = "22222222-2222-4222-8222-222222222222".parse().unwrap();
    sqlx::query("UPDATE products SET unit_id = $1 WHERE id = $2")
        .bind(g)
        .bind(measured)
        .execute(&pool)
        .await
        .unwrap();
    stock(&pool, actor, measured, dec!(10)).await;
    let (sale, _, _) = charged_sale(&pool, actor, measured, dec!(2.5)).await;
    let (status, detail) = note_http(&pool, &cookie, sale, measured, dec!(1.5)).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "detail: {detail}");
}

// --- Historical return snapshots (S3) -----------------------------------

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
    .expect("set customer tax id");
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

async fn get_json(
    pool: &PgPool,
    cookie: &str,
    uri: &str,
) -> (axum::http::StatusCode, serde_json::Value) {
    use tower::ServiceExt;

    let response = app(pool.clone())
        .oneshot(
            with_session("GET", uri, cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// Complete a cash sale to a named customer, using as many units as requested.
async fn charged_customer_sale(
    pool: &PgPool,
    actor: Uuid,
    customer: Uuid,
    product: Uuid,
    quantity: Decimal,
) -> Uuid {
    let (sale, _) = sales::open_draft(pool, actor).await.expect("draft");
    sales::add_item(pool, sale, product, quantity)
        .await
        .expect("item");
    sales::set_customer(pool, sale, Some(customer))
        .await
        .expect("customer");
    let total = sales::get(pool, sale).await.expect("sale").total();
    let method = cash(pool).await;
    sales::complete(
        pool,
        sale,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: total,
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect("charge");
    sale
}

/// Creditable lines, the summary header and issued credit-note items all keep
/// the parent sale's frozen snapshots after customer/catalog renames.
#[sqlx::test]
async fn credit_notes_preserve_parent_sale_snapshots_after_catalog_renames(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let customer = seed_customer_with_tax_id(&pool, "Ana", Some("TAX-OLD")).await;
    let product = seed_product_with_sku(&pool, "Flour", Some("SKU-OLD"), dec!(50.00)).await;
    assign_unit_by_code(&pool, product, "g").await;
    stock(&pool, actor, product, dec!(10)).await;

    let sale = charged_customer_sale(&pool, actor, customer, product, dec!(2)).await;

    set_customer_tax_id(&pool, customer, "TAX-NEW").await;
    update_product_identity(&pool, product, Some("Harina"), Some("SKU-NEW")).await;
    assign_unit_by_code(&pool, product, "unit").await;

    let (status, summary) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/sales/{sale}/credit-notes"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["customer_tax_id"], "TAX-OLD");
    assert_eq!(summary["items"][0]["product_name"], "Flour");
    assert_eq!(summary["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(summary["items"][0]["unit_code"], "g");

    let (status, created) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        serde_json::json!({
            "reason": "Customer changed their mind",
            "items": [{ "product_id": product, "quantity": "1" }],
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "create: {created}");
    assert_eq!(created["items"][0]["product_name"], "Flour");
    assert_eq!(created["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(created["items"][0]["unit_code"], "g");

    let (status, after) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/sales/{sale}/credit-notes"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "after: {after}");
    assert_eq!(after["customer_tax_id"], "TAX-OLD");
    assert_eq!(
        after["credit_notes"][0]["items"][0]["product_name"],
        "Flour"
    );
    assert_eq!(
        after["credit_notes"][0]["items"][0]["product_sku"],
        "SKU-OLD"
    );
    assert_eq!(after["credit_notes"][0]["items"][0]["unit_code"], "g");
}

/// A NULL customer tax ID or product SKU at completion stays null on both the
/// creditable-line view and issued credit notes after later registry edits.
#[sqlx::test]
async fn credit_notes_keep_null_parent_sale_snapshots(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let customer = seed_customer_with_tax_id(&pool, "Ana", None).await;
    let product = seed_product_with_sku(&pool, "Flour", None, dec!(50.00)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let sale = charged_customer_sale(&pool, actor, customer, product, dec!(2)).await;

    set_customer_tax_id(&pool, customer, "TAX-LATE").await;
    update_product_identity(&pool, product, None, Some("SKU-LATE")).await;

    let (status, summary) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/sales/{sale}/credit-notes"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["customer_tax_id"], serde_json::Value::Null);
    assert_eq!(summary["items"][0]["product_name"], "Flour");
    assert_eq!(summary["items"][0]["product_sku"], serde_json::Value::Null);
    assert_eq!(summary["items"][0]["unit_code"], "unit");

    let (status, created) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        serde_json::json!({
            "reason": "Customer changed their mind",
            "items": [{ "product_id": product, "quantity": "1" }],
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "create: {created}");
    assert_eq!(created["items"][0]["product_name"], "Flour");
    assert_eq!(created["items"][0]["product_sku"], serde_json::Value::Null);
    assert_eq!(created["items"][0]["unit_code"], "unit");
}

/// Credit notes receive sequential document numbers (`1`, `2`, ...) on create,
/// idempotent replays return the original `doc_number` without burning the
/// sequence, and the sale summary exposes `sale_doc_number` (`null` on draft,
/// positive integer once completed).
#[sqlx::test]
async fn credit_notes_assign_sequential_doc_numbers_and_preserve_on_replay(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let product = seed_product(&pool, "Flour", dec!(50.00)).await;
    stock(&pool, actor, product, dec!(10)).await;

    // A draft sale has `sale_doc_number: null` on its credit-notes summary.
    let (draft_id, _) = sales::open_draft(&pool, actor).await.expect("draft");
    let (status, draft_summary) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/sales/{draft_id}/credit-notes"),
    )
    .await;
    assert_eq!(
        status,
        axum::http::StatusCode::OK,
        "draft summary: {draft_summary}"
    );
    assert_eq!(draft_summary["sale_doc_number"], serde_json::Value::Null);

    // A completed sale exposes its positive `sale_doc_number` on the summary.
    let (sale, _, _) = charged_sale(&pool, actor, product, dec!(3)).await;
    let (status, summary) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/sales/{sale}/credit-notes"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["sale_doc_number"], 1);

    // First credit note receives doc_number = 1.
    let payload = serde_json::json!({
        "reason": "Damaged bag",
        "idempotency_key": "cn-doc-1",
        "items": [{ "product_id": product, "quantity": "1" }],
    });
    let (status, first) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        payload.clone(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "first: {first}");
    assert_eq!(first["doc_number"], 1);

    // Idempotent replay returns 200 with the same doc_number and does not burn the sequence.
    let (status, replay) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        payload,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["id"], first["id"]);
    assert_eq!(replay["doc_number"], 1);

    // Second distinct credit note receives doc_number = 2 (no gap from the replay).
    let (status, second) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        serde_json::json!({
            "reason": "Second return",
            "idempotency_key": "cn-doc-2",
            "items": [{ "product_id": product, "quantity": "1" }],
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "second: {second}");
    assert_eq!(second["doc_number"], 2);

    // Summary lists both credit notes with their sequential doc_numbers.
    let (status, after) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/sales/{sale}/credit-notes"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "after: {after}");
    assert_eq!(after["sale_doc_number"], 1);
    let notes = after["credit_notes"].as_array().expect("credit_notes");
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["doc_number"], 1);
    assert_eq!(notes[1]["doc_number"], 2);
}

/// Wallet-refund credit notes (both walk-in and multi-tender registered-customer
/// sales) record one `payments` header (`credit_note_refund`/`outflow`) and
/// `payment_tenders` 1:1 with each `cash_leg` journal line, exposing `payment_id`
/// and `payment_doc_number` on create, GET summary, and idempotent replay without
/// consuming a new sequence value.
#[sqlx::test]
async fn credit_note_wallet_refund_records_operational_payment_across_walkin_and_multi_tender_customer(
    pool: PgPool,
) {
    use serde_json::{Value, json};

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let product = seed_product(&pool, "Flour", dec!(50.00)).await;
    stock(&pool, actor, product, dec!(20)).await;

    let cash_method = cash(&pool).await;
    let cash_wallet = wallet_of(&pool, cash_method).await;
    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Card Bank".to_string(),
        },
    )
    .await
    .expect("card wallet");
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .expect("card method");

    // 1. Walk-in sale (customer_id IS NULL) paid 40% cash + 60% card (payment doc #1).
    let (walkin_sale, _) = sales::open_draft(&pool, actor).await.expect("walkin draft");
    sales::add_item(&pool, walkin_sale, product, dec!(2))
        .await
        .expect("item");
    sales::complete(
        &pool,
        walkin_sale,
        actor,
        &[
            SalePaymentInput {
                payment_method_id: cash_method,
                amount: dec!(40.00),
                reference_number: None,
                note: None,
            },
            SalePaymentInput {
                payment_method_id: card_method,
                amount: dec!(60.00),
                reference_number: None,
                note: None,
            },
        ],
    )
    .await
    .expect("complete walkin");

    let walkin_payload = json!({
        "reason": "Walk-in split return",
        "idempotency_key": "cn-op-walkin",
        "items": [{ "product_id": product, "quantity": "1" }],
    });
    let (status, first) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{walkin_sale}/credit-notes"),
        walkin_payload.clone(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "first: {first}");

    let walkin_note_id: Uuid = first["id"].as_str().unwrap().parse().unwrap();
    let walkin_pay_id: Uuid = first["payment_id"]
        .as_str()
        .expect("walkin payment_id")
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
    .bind(walkin_pay_id)
    .fetch_one(&pool)
    .await
    .expect("payment row");
    let expected_entry_id: Uuid =
        sqlx::query_scalar("SELECT id FROM journal_entries WHERE credit_note_id = $1")
            .bind(walkin_note_id)
            .fetch_one(&pool)
            .await
            .expect("journal entry");
    assert_eq!(payment_row.0, 2);
    assert_eq!(payment_row.1, "credit_note_refund");
    assert_eq!(payment_row.2, "outflow");
    assert_eq!(payment_row.3, dec!(50.00));
    assert_eq!(payment_row.4, expected_entry_id);
    assert_eq!(payment_row.5, None);
    assert_eq!(payment_row.6, None);
    assert_eq!(payment_row.7, None);
    assert_eq!(payment_row.8, None);
    assert_eq!(payment_row.9, Some(walkin_note_id));
    assert_eq!(payment_row.10, None);
    assert_eq!(payment_row.11, None);

    let tenders: Vec<TenderRow> = sqlx::query_as(
        "SELECT line_no, payment_method_id, wallet_id, amount, journal_line_id, reference_number, note
         FROM payment_tenders
         WHERE payment_id = $1
         ORDER BY line_no ASC",
    )
    .bind(walkin_pay_id)
    .fetch_all(&pool)
    .await
    .expect("tenders");
    let cash_legs: Vec<(Uuid, Uuid, Uuid, Decimal)> = sqlx::query_as(
        "SELECT jl.id, jl.payment_method_id, w.id, jl.credit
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
            .any(|t| t.2 == card_wallet && t.3 == dec!(30.00))
    );

    // Idempotent replay returns 200 with the same payment_id/doc_number and no extra row.
    let (status, replay) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{walkin_sale}/credit-notes"),
        walkin_payload,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["payment_id"], first["payment_id"]);
    assert_eq!(replay["payment_doc_number"], 2);

    // GET summary exposes the same payment_id/doc_number.
    let (status, summary) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/sales/{walkin_sale}/credit-notes"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "summary: {summary}");
    assert_eq!(
        summary["credit_notes"][0]["payment_id"],
        first["payment_id"]
    );
    assert_eq!(summary["credit_notes"][0]["payment_doc_number"], 2);

    // 2. Registered customer sale paid cash + card (payment doc #3 — proves replay burned no seq).
    let customer = seed_customer(&pool, "Ada").await;
    let (cust_sale, _) = sales::open_draft(&pool, actor).await.expect("cust draft");
    sales::set_customer(&pool, cust_sale, Some(customer))
        .await
        .expect("set customer");
    sales::add_item(&pool, cust_sale, product, dec!(2))
        .await
        .expect("item");
    sales::complete(
        &pool,
        cust_sale,
        actor,
        &[
            SalePaymentInput {
                payment_method_id: cash_method,
                amount: dec!(40.00),
                reference_number: None,
                note: None,
            },
            SalePaymentInput {
                payment_method_id: card_method,
                amount: dec!(60.00),
                reference_number: None,
                note: None,
            },
        ],
    )
    .await
    .expect("complete cust sale");

    let (status, cust_note) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{cust_sale}/credit-notes"),
        json!({
            "reason": "Customer split return",
            "items": [{ "product_id": product, "quantity": "1" }],
        }),
    )
    .await;
    assert_eq!(
        status,
        axum::http::StatusCode::CREATED,
        "cust note: {cust_note}"
    );
    let cust_pay_id: Uuid = cust_note["payment_id"]
        .as_str()
        .expect("cust payment_id")
        .parse()
        .unwrap();
    assert_eq!(cust_note["payment_doc_number"], 4);

    let stored_customer: Option<Uuid> =
        sqlx::query_scalar("SELECT customer_id FROM payments WHERE id = $1")
            .bind(cust_pay_id)
            .fetch_one(&pool)
            .await
            .expect("customer_id");
    assert_eq!(stored_customer, Some(customer));

    // Customer account statement exposes operational_payment_id on return_refund lines
    // while keeping doc_number as the credit note's doc_number.
    let (status, account) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/customers/{customer}/account"),
    )
    .await;
    assert_eq!(
        status,
        axum::http::StatusCode::OK,
        "customer account status"
    );
    let refund_entries: Vec<&Value> = account["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "return_refund")
        .collect();
    assert_eq!(refund_entries.len(), 2);
    for entry in refund_entries {
        assert_eq!(entry["doc_number"], cust_note["doc_number"]);
        assert_eq!(entry["operational_payment_id"], cust_note["payment_id"]);
    }
}

/// Debt-only and `customer_credit` credit notes do not write a `payments` row
/// and do not advance `payments_doc_number_seq`.
#[sqlx::test]
async fn credit_note_without_wallet_refund_skips_operational_payment_and_preserves_sequence(
    pool: PgPool,
) {
    use serde_json::{Value, json};

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let customer = seed_customer(&pool, "Grace").await;
    let product = seed_product(&pool, "Sugar", dec!(25.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let cash_method = cash(&pool).await;

    // Mixed sale: 4 x 25 = 100 (50 cash -> payment doc #1, 50 on_account).
    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::set_customer(&pool, sale, Some(customer))
        .await
        .expect("customer");
    sales::add_item(&pool, sale, product, dec!(4))
        .await
        .expect("item");
    sales::complete_with_on_account(
        &pool,
        sale,
        actor,
        &[SalePaymentInput {
            payment_method_id: cash_method,
            amount: dec!(50.00),
            reference_number: None,
            note: None,
        }],
        dec!(50.00),
    )
    .await
    .expect("complete mixed");

    // 1. Debt-only return (2 x 25 = 50 cancels all open debt, 0 cash refunded).
    let (status, debt_note) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        json!({
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "2" }],
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "debt: {debt_note}");
    assert_eq!(debt_note["debt_cancelled"], "50.00");
    assert_eq!(debt_note["refunds"].as_array().unwrap().len(), 0);
    assert_eq!(debt_note["payment_id"], Value::Null);
    assert_eq!(debt_note["payment_doc_number"], Value::Null);

    // 2. Customer-credit return (1 x 25 = 25 granted as customer credit, 0 cash refunded).
    let (status, credit_note) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        json!({
            "surplus_mode": "customer_credit",
            "items": [{ "product_id": product, "quantity": "1" }],
        }),
    )
    .await;
    assert_eq!(
        status,
        axum::http::StatusCode::CREATED,
        "credit note status"
    );
    assert_eq!(credit_note["credit_granted"], "25.00");
    assert_eq!(credit_note["refunds"].as_array().unwrap().len(), 0);
    assert_eq!(credit_note["payment_id"], Value::Null);
    assert_eq!(credit_note["payment_doc_number"], Value::Null);

    let payments_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM payments")
        .fetch_one(&pool)
        .await
        .expect("payments count");
    assert_eq!(payments_count, 1);

    // 3. Final wallet_refund return (1 x 25 = 25) gets payment_doc_number = 2 (no seq gap).
    let (status, cash_note) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        json!({
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }],
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "cash: {cash_note}");
    assert!(cash_note["payment_id"].as_str().is_some());
    assert_eq!(cash_note["payment_doc_number"], 2);
}

/// Baseline regression: a legacy wallet-refund credit note without a `payments`
/// row still reads on `GET` and replays on `POST` cleanly with `payment_id: null`
/// and `payment_doc_number: null`.
#[sqlx::test]
async fn credit_note_reads_and_replay_preserve_legacy_wallet_refund_without_payment_row(
    pool: PgPool,
) {
    use organox::ledger::{
        self as app_ledger, JournalEntrySource, JournalEntryType, JournalLineKind, NewJournalEntry,
        NewJournalLine, SALES_REVENUE_ACCOUNT_ID,
    };
    use serde_json::{Value, json};

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let product = seed_product(&pool, "Oats", dec!(40.00)).await;
    stock(&pool, actor, product, dec!(5)).await;
    let (sale, method, _) = charged_sale(&pool, actor, product, dec!(2)).await;

    let sale_item_id: Uuid =
        sqlx::query_scalar("SELECT id FROM sale_items WHERE sale_id = $1 AND product_id = $2")
            .bind(sale)
            .bind(product)
            .fetch_one(&pool)
            .await
            .expect("sale_item");
    let wallet_account: Uuid = sqlx::query_scalar(
        "SELECT w.ledger_account_id
         FROM payment_methods pm
         JOIN wallets w ON w.id = pm.wallet_id
         WHERE pm.id = $1",
    )
    .bind(method)
    .fetch_one(&pool)
    .await
    .expect("wallet account");

    // Seed a legacy wallet_refund credit note directly without a `payments` header.
    let legacy_note_id = Uuid::now_v7();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, surplus_mode, reason, created_by, idempotency_key)
         VALUES ($1, $2, 40.00, 'wallet_refund', 'Legacy return', $3, 'legacy-cn-key')",
    )
    .bind(legacy_note_id)
    .bind(sale)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO credit_note_items
             (id, credit_note_id, sale_id, sale_item_id, product_id,
              product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Oats', NULL, 'unit', 1, 40.00)",
    )
    .bind(Uuid::now_v7())
    .bind(legacy_note_id)
    .bind(sale)
    .bind(sale_item_id)
    .bind(product)
    .execute(&mut *tx)
    .await
    .unwrap();
    app_ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::CreditNote,
            source: JournalEntrySource::CreditNote(legacy_note_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("legacy credit note"),
            created_by: actor,
            lines: vec![
                NewJournalLine::debit(
                    SALES_REVENUE_ACCOUNT_ID,
                    JournalLineKind::RevenueLeg,
                    dec!(40.00),
                ),
                NewJournalLine::credit(wallet_account, JournalLineKind::CashLeg, dec!(40.00))
                    .with_payment_method(Some(method)),
            ],
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // GET returns the legacy note cleanly with null payment fields and intact refund.
    let (status, summary) = get_json(
        &pool,
        &cookie,
        &format!("/api/v1/sales/{sale}/credit-notes"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "summary: {summary}");
    let notes = summary["credit_notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["id"], legacy_note_id.to_string());
    assert_eq!(notes[0]["payment_id"], Value::Null);
    assert_eq!(notes[0]["payment_doc_number"], Value::Null);
    assert_eq!(notes[0]["refunds"].as_array().unwrap().len(), 1);
    assert_eq!(notes[0]["refunds"][0]["amount"], "40.00");

    // Idempotent replay also returns 200 with null payment fields and intact refund.
    let (status, replay) = post_json(
        &pool,
        &cookie,
        format!("/api/v1/sales/{sale}/credit-notes"),
        json!({
            "reason": "Legacy return",
            "idempotency_key": "legacy-cn-key",
            "items": [{ "product_id": product, "quantity": "1" }],
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["id"], legacy_note_id.to_string());
    assert_eq!(replay["payment_id"], Value::Null);
    assert_eq!(replay["payment_doc_number"], Value::Null);
    assert_eq!(replay["refunds"][0]["amount"], "40.00");
}

// --- T6: credit notes at effective adjusted price (S5) ------------------

async fn set_catalog_price(pool: &PgPool, product: Uuid, price: Decimal) {
    sqlx::query("UPDATE products SET price = $2 WHERE id = $1")
        .bind(product)
        .bind(price)
        .execute(pool)
        .await
        .expect("update catalog price");
}

async fn enable_price_updates(pool: &PgPool) {
    use organox::settings::model::{UnpaidSalePriceUpdateDirection, UnpaidSalePriceUpdateTiming};

    organox::settings::repository::update_with_unpaid_sale_price_updates(
        pool,
        None,
        None,
        None,
        None,
        None,
        Some(true),
        Some(UnpaidSalePriceUpdateTiming::Immediately),
        Some(UnpaidSalePriceUpdateDirection::UpOnly),
        None,
    )
    .await
    .expect("enable price updates");
}

async fn emit_revaluation_debit_note(
    pool: &PgPool,
    actor: Uuid,
    customer: Uuid,
) -> organox::debit_notes::model::DebitNoteDetail {
    use organox::debit_notes::service::{self as debit_notes, EmitCustomerInput};

    debit_notes::emit_customer(
        pool,
        customer,
        EmitCustomerInput {
            sale_ids: None,
            note: None,
            idempotency_key: None,
            actor_id: actor,
        },
    )
    .await
    .expect("emit debit note")
    .debit_notes
    .into_iter()
    .next()
    .expect("emitted debit note")
}

async fn open_sale_charges(
    pool: &PgPool,
    sale: Uuid,
) -> Vec<organox::ledger::model::OpenChargeLine> {
    organox::ledger::repository::open_charge_lines_for_sale(pool, sale)
        .await
        .expect("open charge lines")
}

#[sqlx::test]
async fn full_return_on_unpaid_revalued_sale_credits_and_cancels_effective_total(pool: PgPool) {
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(2),
        Some(customer),
        None,
        dec!(0),
    )
    .await;

    set_catalog_price(&pool, product, dec!(120.00)).await;
    enable_price_updates(&pool).await;
    let debit_note = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(debit_note.note.total, dec!(40.00));

    let summary = credit_notes::for_sale(&pool, sale)
        .await
        .expect("credit summary");
    assert_eq!(summary.sale_total, dec!(240.00));
    assert_eq!(summary.refundable_total, dec!(240.00));
    assert_eq!(summary.lines[0].unit_price, dec!(120.00));

    let note = credit_notes::create(&pool, sale, actor, "Full return", &[line(product, dec!(2))])
        .await
        .expect("credit note");
    assert_eq!(note.note.total, dec!(240.00));
    assert_eq!(note.items[0].unit_price, dec!(120.00));
    assert_eq!(note.debt_cancelled, dec!(240.00));
    assert_eq!(note.credit_granted, Decimal::ZERO);
    assert!(note.refunds.is_empty());

    assert!(
        open_sale_charges(&pool, sale).await.is_empty(),
        "both the sale charge and its debit-note charge are settled"
    );
    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn partial_and_full_returns_on_partially_paid_revalued_sale_refund_all_tenders(pool: PgPool) {
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let wallet = wallet_of(&pool, method).await;

    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(2),
        Some(customer),
        Some(method),
        dec!(100.00),
    )
    .await;
    assert_eq!(balance(&pool, wallet).await, dec!(100.00));

    set_catalog_price(&pool, product, dec!(120.00)).await;
    enable_price_updates(&pool).await;
    let debit_note = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(debit_note.note.total, dec!(20.00));

    let summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(summary.sale_total, dec!(220.00));
    assert_eq!(summary.lines[0].unit_price, dec!(110.00));

    let first = credit_notes::create(&pool, sale, actor, "First unit", &[line(product, dec!(1))])
        .await
        .expect("first credit note");
    assert_eq!(first.note.total, dec!(110.00));
    assert_eq!(first.debt_cancelled, dec!(110.00));
    assert_eq!(first.credit_granted, Decimal::ZERO);
    assert!(first.refunds.is_empty());

    let remaining: Decimal = open_sale_charges(&pool, sale)
        .await
        .into_iter()
        .map(|line| line.outstanding)
        .sum();
    assert_eq!(remaining, dec!(10.00));

    // Collect the last 10 against the sale: the sale charge is already fully
    // covered, so this payment lands on the debit-note charge line.
    let _receipt = organox::customer_accounts::service::collect(
        &pool,
        customer,
        organox::customer_accounts::service::CollectInput {
            payment_method_id: method,
            amount: dec!(10.00),
            allocations: &[(sale, dec!(10.00))],
            idempotency_key: None,
            reference_number: None,
            note: None,
            actor,
        },
    )
    .await
    .expect("receipt");
    assert!(open_sale_charges(&pool, sale).await.is_empty());
    assert_eq!(balance(&pool, wallet).await, dec!(110.00));

    let second = credit_notes::create(&pool, sale, actor, "Second unit", &[line(product, dec!(1))])
        .await
        .expect("second credit note");
    assert_eq!(second.note.total, dec!(110.00));
    assert_eq!(second.debt_cancelled, Decimal::ZERO);
    assert_eq!(second.credit_granted, Decimal::ZERO);
    assert_eq!(second.refunds.len(), 1);
    assert_eq!(second.refunds[0].amount, dec!(110.00));
    assert_eq!(balance(&pool, wallet).await, Decimal::ZERO);

    let final_summary = credit_notes::for_sale(&pool, sale)
        .await
        .expect("final summary");
    assert_eq!(final_summary.sale_total, dec!(220.00));
    assert_eq!(final_summary.refunded_total, dec!(220.00));
    assert_eq!(final_summary.refundable_total, Decimal::ZERO);
    assert!(open_sale_charges(&pool, sale).await.is_empty());

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn full_return_on_odd_cent_debit_note_cap_succeeds_without_trigger_failure(pool: PgPool) {
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let wallet = wallet_of(&pool, method).await;

    // 2 @ 10.00 = 20.00 with 10.00 paid on account leaves a 0.5 unpaid ratio;
    // raising the catalog price by 0.01 emits a 0.01 debit note and a 20.01 cap.
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(2),
        Some(customer),
        Some(method),
        dec!(10.00),
    )
    .await;
    set_catalog_price(&pool, product, dec!(10.01)).await;
    enable_price_updates(&pool).await;
    let debit_note = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(debit_note.note.total, dec!(0.01));

    let summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(summary.sale_total, dec!(20.01));

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "Full odd-cent return",
        &[line(product, dec!(2))],
    )
    .await
    .expect("odd-cent cap full return");
    assert_eq!(note.note.total, dec!(20.01));
    assert_eq!(note.debt_cancelled, dec!(10.01));
    assert_eq!(note.credit_granted, Decimal::ZERO);
    assert_eq!(note.refunds.len(), 1);
    assert_eq!(note.refunds[0].amount, dec!(10.00));
    assert_eq!(balance(&pool, wallet).await, Decimal::ZERO);

    assert!(open_sale_charges(&pool, sale).await.is_empty());
    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
    assert_eq!(position.outstanding_total, Decimal::ZERO);
}

#[sqlx::test]
async fn return_after_reversed_debit_note_reverts_to_original_unit_price(pool: PgPool) {
    use organox::debit_notes::service::{self as debit_notes, ReverseDebitNoteInput};

    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(2),
        Some(customer),
        None,
        dec!(0),
    )
    .await;

    set_catalog_price(&pool, product, dec!(120.00)).await;
    enable_price_updates(&pool).await;
    let debit_note = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(debit_note.note.total, dec!(40.00));

    let before = credit_notes::for_sale(&pool, sale)
        .await
        .expect("summary before reversal");
    assert_eq!(before.sale_total, dec!(240.00));
    assert_eq!(before.lines[0].unit_price, dec!(120.00));

    debit_notes::reverse(
        &pool,
        customer,
        debit_note.note.id,
        ReverseDebitNoteInput {
            reason: "Price corrected".into(),
            idempotency_key: None,
            actor_id: actor,
        },
    )
    .await
    .expect("reverse debit note");

    let after = credit_notes::for_sale(&pool, sale)
        .await
        .expect("summary after reversal");
    assert_eq!(after.sale_total, dec!(200.00));
    assert_eq!(after.lines[0].unit_price, dec!(100.00));

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "Return after reversal",
        &[line(product, dec!(1))],
    )
    .await
    .expect("credit note");
    assert_eq!(note.note.total, dec!(100.00));
    assert_eq!(note.items[0].unit_price, dec!(100.00));
    assert_eq!(note.debt_cancelled, dec!(100.00));
    assert_eq!(note.credit_granted, Decimal::ZERO);
    assert!(note.refunds.is_empty());
}

#[sqlx::test]
async fn reversing_credit_note_that_cancelled_a_debit_note_charge_restores_both_charges(
    pool: PgPool,
) {
    use organox::credit_notes::service::ReverseCreditNoteInput;

    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(2),
        Some(customer),
        None,
        dec!(0),
    )
    .await;

    set_catalog_price(&pool, product, dec!(120.00)).await;
    enable_price_updates(&pool).await;
    let debit_note = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(debit_note.note.total, dec!(40.00));

    let note = credit_notes::create(&pool, sale, actor, "Full return", &[line(product, dec!(2))])
        .await
        .expect("credit note");
    assert_eq!(note.note.total, dec!(240.00));
    assert_eq!(note.debt_cancelled, dec!(240.00));
    assert!(open_sale_charges(&pool, sale).await.is_empty());

    let reversed = credit_notes::reverse(
        &pool,
        note.note.id,
        ReverseCreditNoteInput {
            reason: "Return undone".into(),
            idempotency_key: None,
            actor_id: actor,
        },
    )
    .await
    .expect("reverse credit note");
    assert!(reversed.note.is_reversed);

    let open = open_sale_charges(&pool, sale).await;
    assert_eq!(open.len(), 2);
    let sale_charge = open
        .iter()
        .find(|line| line.debit_note_id.is_none())
        .expect("original sale charge");
    assert_eq!(sale_charge.outstanding, dec!(200.00));
    let dn_charge = open
        .iter()
        .find(|line| line.debit_note_id == Some(debit_note.note.id))
        .expect("debit-note charge");
    assert_eq!(dn_charge.outstanding, dec!(40.00));

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(240.00));
    assert_eq!(position.outstanding_total, dec!(240.00));
    assert!(position.is_consistent());

    let reissued = credit_notes::create(
        &pool,
        sale,
        actor,
        "Return again",
        &[line(product, dec!(2))],
    )
    .await
    .expect("reissued credit note");
    assert_eq!(reissued.note.total, dec!(240.00));
    assert_eq!(reissued.debt_cancelled, dec!(240.00));
    assert!(open_sale_charges(&pool, sale).await.is_empty());
}

#[sqlx::test]
async fn non_revalued_sale_preserves_original_unit_price_and_credit_summary(pool: PgPool) {
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let sale = sale_part_on_account(
        &pool,
        actor,
        product,
        dec!(2),
        Some(customer),
        None,
        dec!(0),
    )
    .await;

    let summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(summary.sale_total, dec!(200.00));
    assert_eq!(summary.refundable_total, dec!(200.00));
    assert_eq!(summary.lines[0].unit_price, dec!(100.00));

    let note = credit_notes::create(
        &pool,
        sale,
        actor,
        "One unit back",
        &[line(product, dec!(1))],
    )
    .await
    .expect("credit note");
    assert_eq!(note.note.total, dec!(100.00));
    assert_eq!(note.items[0].unit_price, dec!(100.00));
    assert_eq!(note.debt_cancelled, dec!(100.00));
    assert_eq!(note.credit_granted, Decimal::ZERO);
    assert!(note.refunds.is_empty());
}

async fn return_one_unit(pool: &PgPool, sale: Uuid, actor: Uuid, product: Uuid) -> Decimal {
    credit_notes::create(pool, sale, actor, "Return", &[line(product, dec!(1))])
        .await
        .expect("credit note")
        .note
        .total
}

#[sqlx::test]
async fn returns_use_remaining_effective_value_when_active_deltas_net_to_zero(pool: PgPool) {
    use organox::debit_notes::service::{self as debit_notes, ReverseDebitNoteInput};
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    enable_price_updates(&pool).await;
    sqlx::query("UPDATE app_settings SET unpaid_sale_price_update_direction = 'both'")
        .execute(&pool)
        .await
        .expect("allow decreases");
    let buyer = Some(customer);
    let sale = sale_part_on_account(&pool, actor, product, dec!(2), buyer, None, dec!(0)).await;
    set_catalog_price(&pool, product, dec!(101.00)).await;
    let plus = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(plus.note.total, dec!(2.00));
    let total = return_one_unit(&pool, sale, actor, product).await;
    assert_eq!(total, dec!(101.00));
    set_catalog_price(&pool, product, dec!(99.00)).await;
    let minus = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(minus.note.total, dec!(-2.00));
    let summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(summary.lines[0].unit_price, dec!(99.00));
    let total = return_one_unit(&pool, sale, actor, product).await;
    assert_eq!(total, dec!(99.00));
    let final_summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(final_summary.refunded_total, dec!(200.00));
    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
    set_catalog_price(&pool, product, dec!(100.00)).await;
    let sale = sale_part_on_account(&pool, actor, product, dec!(2), buyer, None, dec!(0)).await;
    set_catalog_price(&pool, product, dec!(120.00)).await;
    let plus = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(plus.note.total, dec!(40.00));
    let total = return_one_unit(&pool, sale, actor, product).await;
    assert_eq!(total, dec!(120.00));
    let recovery = ReverseDebitNoteInput {
        reason: "Price corrected".into(),
        idempotency_key: None,
        actor_id: actor,
    };
    debit_notes::reverse(&pool, customer, plus.note.id, recovery)
        .await
        .expect("reverse debit note");
    let summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(summary.sale_total, dec!(200.00));
    assert_eq!(summary.lines[0].unit_price, dec!(80.00));
    let total = return_one_unit(&pool, sale, actor, product).await;
    assert_eq!(total, dec!(80.00));
    let final_summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(final_summary.refunded_total, dec!(200.00));
    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
}

#[rustfmt::skip]
#[sqlx::test]
async fn net_zero_debit_deltas_after_revalued_return_uses_remaining_value(pool: PgPool) {
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let sale = sale_part_on_account(&pool, actor, product, dec!(3), Some(customer), None, dec!(0)).await;
    enable_price_updates(&pool).await;
    sqlx::query("UPDATE app_settings SET unpaid_sale_price_update_direction = 'both'").execute(&pool).await.expect("both");
    set_catalog_price(&pool, product, dec!(98.00)).await;
    assert_eq!(emit_revaluation_debit_note(&pool, actor, customer).await.note.total, dec!(-6.00));
    let first = credit_notes::create(&pool, sale, actor, "One", &[line(product, dec!(1))]).await.expect("first");
    assert_eq!(first.note.total, dec!(98.00));
    set_catalog_price(&pool, product, dec!(101.00)).await;
    assert_eq!(emit_revaluation_debit_note(&pool, actor, customer).await.note.total, dec!(6.00));
    let rest = credit_notes::create(&pool, sale, actor, "Rest", &[line(product, dec!(2))]).await.expect("rest");
    assert_eq!(rest.note.total, dec!(202.00));
    assert_eq!(rest.items[0].unit_price, dec!(101.00));
    assert_eq!(credit_notes::for_sale(&pool, sale).await.expect("summary").refunded_total, dec!(300.00));
}

#[rustfmt::skip]
#[sqlx::test]
async fn unrevalued_fractional_returns_keep_base_price_across_rounding(pool: PgPool) {
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Sugar", dec!(10.01)).await;
    let filler = seed_product(&pool, "Flour", dec!(100.00)).await;
    assign_gram_unit(&pool, product).await;
    stock(&pool, actor, product, dec!(10)).await;
    stock(&pool, actor, filler, dec!(1)).await;
    let (sale, _) = sales::open_draft(&pool, actor).await.expect("draft");
    sales::add_item(&pool, sale, product, dec!(2.000)).await.expect("item");
    sales::add_item(&pool, sale, filler, dec!(1)).await.expect("filler");
    let total = sales::get(&pool, sale).await.expect("sale").total();
    let method = cash(&pool).await;
    let payment = [SalePaymentInput { payment_method_id: method, amount: total, reference_number: None, note: None }];
    sales::complete(&pool, sale, actor, &payment).await.expect("charge");
    for _ in 0..4 {
        let note = credit_notes::create(&pool, sale, actor, "Part", &[line(product, dec!(0.500))]).await.expect("part");
        assert_eq!(note.note.total, dec!(5.01));
        assert_eq!(note.items[0].unit_price, dec!(10.01));
    }
    assert_eq!(credit_notes::for_sale(&pool, sale).await.expect("summary").refunded_total, dec!(20.04));
}

#[rustfmt::skip]
#[sqlx::test]
async fn reversed_revaluation_after_partial_return_uses_remaining_value(pool: PgPool) {
    use organox::debit_notes::service::{self as debit_notes, ReverseDebitNoteInput};
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let sale = sale_part_on_account(&pool, actor, product, dec!(3), Some(customer), None, dec!(0)).await;
    enable_price_updates(&pool).await;
    set_catalog_price(&pool, product, dec!(120.00)).await;
    let dn = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(dn.note.total, dec!(60.00));
    let first = credit_notes::create(&pool, sale, actor, "One", &[line(product, dec!(1))]).await.expect("first");
    assert_eq!(first.note.total, dec!(120.00));
    let recovery = ReverseDebitNoteInput { reason: "Corrected".into(), idempotency_key: None, actor_id: actor };
    debit_notes::reverse(&pool, customer, dn.note.id, recovery).await.expect("reverse");
    for _ in 0..2 {
        let note = credit_notes::create(&pool, sale, actor, "Next", &[line(product, dec!(1))]).await.expect("next");
        assert_eq!(note.note.total, dec!(90.00));
        assert_eq!(note.items[0].unit_price, dec!(90.00));
    }
    assert_eq!(credit_notes::for_sale(&pool, sale).await.expect("summary").refunded_total, dec!(300.00));
}

#[rustfmt::skip]
#[sqlx::test]
async fn full_odd_cent_revalued_return_credits_exact_remaining_value(pool: PgPool) {
    let (actor, _) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(10.00)).await;
    stock(&pool, actor, product, dec!(200)).await;
    let method = cash(&pool).await;
    let wallet = wallet_of(&pool, method).await;
    let sale = sale_part_on_account(&pool, actor, product, dec!(100), Some(customer), Some(method), dec!(500.00)).await;
    set_catalog_price(&pool, product, dec!(10.01)).await;
    enable_price_updates(&pool).await;
    let debit_note = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(debit_note.note.total, dec!(0.50));
    let summary = credit_notes::for_sale(&pool, sale).await.expect("summary");
    assert_eq!(summary.sale_total, dec!(1000.50));
    let note = credit_notes::create(&pool, sale, actor, "Full return", &[line(product, dec!(100))]).await.expect("full return");
    assert_eq!(note.note.total, dec!(1000.50));
    assert_eq!(note.debt_cancelled, dec!(500.50));
    assert_eq!(note.credit_granted, Decimal::ZERO); assert_eq!(note.refunds.len(), 1); assert_eq!(note.refunds[0].amount, dec!(500.00));
    assert_eq!(balance(&pool, wallet).await, Decimal::ZERO);
    assert!(open_sale_charges(&pool, sale).await.is_empty());
    let position = ledger::account_position(&pool, customer).await.expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert!(position.is_consistent());

    // Splitting the same return into 50 + 50 lands on the same exact total.
    set_catalog_price(&pool, product, dec!(10.00)).await;
    let split_sale = sale_part_on_account(&pool, actor, product, dec!(100), Some(customer), Some(method), dec!(500.00)).await;
    set_catalog_price(&pool, product, dec!(10.01)).await;
    let split_dn = emit_revaluation_debit_note(&pool, actor, customer).await; assert_eq!(split_dn.note.total, dec!(0.50));
    let first = credit_notes::create(&pool, split_sale, actor, "First 50", &[line(product, dec!(50))]).await.expect("first");
    let second = credit_notes::create(&pool, split_sale, actor, "Last 50", &[line(product, dec!(50))]).await.expect("second");
    assert_eq!(first.note.total, dec!(500.50)); assert_eq!(second.note.total, dec!(500.00));
    assert_eq!(first.note.total + second.note.total, note.note.total);
    assert!(open_sale_charges(&pool, split_sale).await.is_empty());
}

#[rustfmt::skip]
#[sqlx::test]
async fn debit_note_reversal_blocked_when_credits_exceed_restored_sale_total(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana").await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let sale = sale_part_on_account(&pool, actor, product, dec!(10), Some(customer), None, dec!(0)).await;
    set_catalog_price(&pool, product, dec!(120.00)).await;
    enable_price_updates(&pool).await;
    let debit_note = emit_revaluation_debit_note(&pool, actor, customer).await;
    assert_eq!(debit_note.note.total, dec!(200.00));
    let note = credit_notes::create(&pool, sale, actor, "Return 9", &[line(product, dec!(9))]).await.expect("credit");
    assert_eq!(note.note.total, dec!(1080.00));
    let cookie = login_cookie(&pool, &password).await;
    let uri = format!("/api/v1/customers/{customer}/debit-notes/{}/reverse", debit_note.note.id);
    let (status, body) = post_json(&pool, &cookie, uri, serde_json::json!({ "reason": "Corrected price" })).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT, "{body}");
    let position = ledger::account_position(&pool, customer).await.expect("position");
    assert_eq!(position.balance, dec!(120.00)); assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, dec!(120.00)); assert!(position.is_consistent());
}
