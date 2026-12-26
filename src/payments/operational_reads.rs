//! Read-side queries and domain projections for unified operational payments
//! (`payments` + `payment_tenders`).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use crate::auth::ActorRef;
use crate::payments::operational::{
    OperationalPaymentKind, ParsePaymentEnumError, PaymentDirection,
};
use crate::payments::repository::RepoError;

/// Filter and pagination parameters for listing operational payments.
#[derive(Debug, Clone, Default)]
pub struct OperationalPaymentsFilter {
    pub kind: Option<OperationalPaymentKind>,
    pub direction: Option<PaymentDirection>,
    pub wallet_id: Option<Uuid>,
    pub payment_method_id: Option<Uuid>,
    pub customer_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub q: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

/// One tender leg attached to an operational payment.
#[derive(Debug, Clone)]
pub struct OperationalPaymentTender {
    pub id: Uuid,
    pub line_no: i16,
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub wallet_id: Uuid,
    pub wallet_name: String,
    pub amount: Decimal,
    pub reference_number: Option<String>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Summary row returned by `GET /api/v1/payments`.
#[derive(Debug, Clone)]
pub struct OperationalPaymentListItem {
    pub id: Uuid,
    pub doc_number: i64,
    pub kind: OperationalPaymentKind,
    pub direction: PaymentDirection,
    pub total: Decimal,
    pub customer_id: Option<Uuid>,
    pub customer_name: Option<String>,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub sale_id: Option<Uuid>,
    pub sale_doc_number: Option<i64>,
    pub purchase_id: Option<Uuid>,
    pub purchase_doc_number: Option<i64>,
    pub credit_note_id: Option<Uuid>,
    pub credit_note_doc_number: Option<i64>,
    pub purchase_return_id: Option<Uuid>,
    pub purchase_return_doc_number: Option<i64>,
    pub expense_id: Option<Uuid>,
    pub expense_doc_number: Option<i64>,
    pub payroll_profile_id: Option<Uuid>,
    pub payroll_settlement_id: Option<Uuid>,
    pub payroll_settlement_doc_number: Option<i64>,
    pub employee_name: Option<String>,
    pub tenders_count: i64,
    pub payment_method_names: Vec<String>,
    pub wallet_names: Vec<String>,
    pub reference_numbers: Vec<String>,
    pub note: Option<String>,
    pub is_reversed: bool,
    pub reversal_entry_id: Option<Uuid>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversal_reason: Option<String>,
    pub operator: Option<ActorRef>,
    pub created_at: DateTime<Utc>,
}

/// Full operational payment detail returned by `GET /api/v1/payments/{id}`.
#[derive(Debug, Clone)]
pub struct OperationalPaymentDetail {
    pub id: Uuid,
    pub doc_number: i64,
    pub kind: OperationalPaymentKind,
    pub direction: PaymentDirection,
    pub total: Decimal,
    pub journal_entry_id: Uuid,
    pub customer_id: Option<Uuid>,
    pub customer_name: Option<String>,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub sale_id: Option<Uuid>,
    pub sale_doc_number: Option<i64>,
    pub purchase_id: Option<Uuid>,
    pub purchase_doc_number: Option<i64>,
    pub credit_note_id: Option<Uuid>,
    pub credit_note_doc_number: Option<i64>,
    pub purchase_return_id: Option<Uuid>,
    pub purchase_return_doc_number: Option<i64>,
    pub expense_id: Option<Uuid>,
    pub expense_doc_number: Option<i64>,
    pub payroll_profile_id: Option<Uuid>,
    pub payroll_settlement_id: Option<Uuid>,
    pub payroll_settlement_doc_number: Option<i64>,
    pub employee_name: Option<String>,
    pub note: Option<String>,
    pub is_reversed: bool,
    pub reversal_entry_id: Option<Uuid>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversal_reason: Option<String>,
    pub operator: Option<ActorRef>,
    pub created_at: DateTime<Utc>,
    pub tenders: Vec<OperationalPaymentTender>,
}

/// Paginated operational payments response model.
#[derive(Debug, Clone)]
pub struct OperationalPaymentsPage {
    pub items: Vec<OperationalPaymentListItem>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

fn parse_kind_and_direction(
    kind: &str,
    direction: &str,
) -> Result<(OperationalPaymentKind, PaymentDirection), ParsePaymentEnumError> {
    Ok((kind.parse()?, direction.parse()?))
}

/// Batch-load tender lines for a set of payment IDs, preserving `line_no ASC`
/// order within each payment.
async fn load_tenders_by_payment_ids<'e, E>(
    executor: E,
    payment_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<OperationalPaymentTender>>, RepoError>
where
    E: PgExecutor<'e>,
{
    if payment_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows = sqlx::query!(
        r#"
        SELECT
            pt.id,
            pt.payment_id,
            pt.line_no,
            pt.payment_method_id,
            pm.name AS "payment_method_name!",
            pt.wallet_id,
            w.name AS "wallet_name!",
            pt.amount,
            pt.reference_number,
            pt.note,
            pt.created_at
        FROM payment_tenders pt
        JOIN payment_methods pm ON pm.id = pt.payment_method_id
        JOIN wallets w ON w.id = pt.wallet_id
        WHERE pt.payment_id = ANY($1)
        ORDER BY pt.payment_id ASC, pt.line_no ASC
        "#,
        payment_ids
    )
    .fetch_all(executor)
    .await?;

    let mut grouped: HashMap<Uuid, Vec<OperationalPaymentTender>> = HashMap::new();
    for row in rows {
        grouped
            .entry(row.payment_id)
            .or_default()
            .push(OperationalPaymentTender {
                id: row.id,
                line_no: row.line_no,
                payment_method_id: row.payment_method_id,
                payment_method_name: row.payment_method_name,
                wallet_id: row.wallet_id,
                wallet_name: row.wallet_name,
                amount: row.amount,
                reference_number: row.reference_number,
                note: row.note,
                created_at: row.created_at,
            });
    }

    Ok(grouped)
}

async fn count_operational_payments(
    pool: &PgPool,
    filter: &OperationalPaymentsFilter,
    q_pattern: Option<&[String]>,
    can_manage_payroll: bool,
) -> Result<i64, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM payments p
        LEFT JOIN customers c ON c.id = p.customer_id
        LEFT JOIN suppliers sup ON sup.id = p.supplier_id
        LEFT JOIN payroll_profiles pp ON pp.id = p.payroll_profile_id
        LEFT JOIN users emp ON emp.id = pp.user_id
        LEFT JOIN payroll_settlements ps ON ps.id = p.payroll_settlement_id
        WHERE ($1::text IS NULL OR p.kind = $1)
          AND ($2::text IS NULL OR p.direction = $2)
          AND (
              $3::uuid IS NULL
              OR EXISTS (
                  SELECT 1
                  FROM payment_tenders pt_w
                  WHERE pt_w.payment_id = p.id
                    AND pt_w.wallet_id = $3
              )
          )
          AND (
              $4::uuid IS NULL
              OR EXISTS (
                  SELECT 1
                  FROM payment_tenders pt_m
                  WHERE pt_m.payment_id = p.id
                    AND pt_m.payment_method_id = $4
              )
          )
          AND ($5::uuid IS NULL OR p.customer_id = $5)
          AND ($6::uuid IS NULL OR p.supplier_id = $6)
          AND ($7::timestamptz IS NULL OR p.created_at >= $7)
          AND ($8::timestamptz IS NULL OR p.created_at <= $8)
          AND public.search_matches(
              $9::text[],
              concat_ws(
                  ' ',
                  p.doc_number::text,
                  'PAY-' || p.doc_number::text,
                  'PAG-' || p.doc_number::text,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment' THEN p.note
                  END,
                  c.name,
                  sup.name,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment' THEN emp.display_name
                  END,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment' THEN ps.doc_number::text
                  END,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment'
                          THEN 'PAY-' || to_char(ps.doc_number, 'FM000000')
                  END,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment'
                          THEN 'PAY-' || ps.doc_number::text
                  END,
                  (
                      SELECT string_agg(
                          concat_ws(' ', pt_q.reference_number, pt_q.note),
                          ' '
                      )
                      FROM payment_tenders pt_q
                      WHERE pt_q.payment_id = p.id
                        AND ($10::boolean OR p.kind <> 'employee_payment')
                  )
              )
          )
        "#,
        filter.kind.map(OperationalPaymentKind::as_str),
        filter.direction.map(PaymentDirection::as_str),
        filter.wallet_id,
        filter.payment_method_id,
        filter.customer_id,
        filter.supplier_id,
        filter.from,
        filter.to,
        q_pattern,
        can_manage_payroll,
    )
    .fetch_one(pool)
    .await?;

    Ok(row.count)
}

/// Paginated operational payments ordered newest first (`created_at DESC, id DESC`).
pub async fn list_operational_payments(
    pool: &PgPool,
    filter: &OperationalPaymentsFilter,
    can_manage_payroll: bool,
) -> Result<OperationalPaymentsPage, RepoError> {
    let limit = filter.limit.clamp(1, 200);
    let offset = filter.offset.max(0);
    let q_pattern = filter
        .q
        .as_deref()
        .and_then(crate::search::normalize)
        .map(|term| crate::search::patterns(&term));

    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.doc_number,
            p.kind,
            p.direction,
            p.total,
            p.customer_id,
            c.name AS "customer_name?",
            p.supplier_id,
            sup.name AS "supplier_name?",
            p.sale_id,
            s.doc_number AS "sale_doc_number?",
            p.purchase_id,
            pur.doc_number AS "purchase_doc_number?",
            p.credit_note_id,
            cn.doc_number AS "credit_note_doc_number?",
            p.purchase_return_id,
            pr.doc_number AS "purchase_return_doc_number?",
            p.expense_id,
            e.doc_number AS "expense_doc_number?",
            p.payroll_profile_id,
            p.payroll_settlement_id,
            ps.doc_number AS "payroll_settlement_doc_number?",
            emp.display_name AS "employee_name?",
            p.note,
            (rev.id IS NOT NULL) AS "is_reversed!",
            rev.id AS "reversal_entry_id?",
            rev.posted_at AS "reversed_at?",
            rev.note AS "reversal_reason?",
            u.id AS "operator_id?",
            u.display_name AS "operator_display_name?",
            p.created_at,
            COUNT(*) OVER () AS "row_total!"
        FROM payments p
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = p.journal_entry_id
        LEFT JOIN customers c ON c.id = p.customer_id
        LEFT JOIN suppliers sup ON sup.id = p.supplier_id
        LEFT JOIN sales s ON s.id = p.sale_id
        LEFT JOIN purchases pur ON pur.id = p.purchase_id
        LEFT JOIN credit_notes cn ON cn.id = p.credit_note_id
        LEFT JOIN purchase_returns pr ON pr.id = p.purchase_return_id
        LEFT JOIN expenses e ON e.id = p.expense_id
        LEFT JOIN payroll_settlements ps ON ps.id = p.payroll_settlement_id
        LEFT JOIN payroll_profiles pp ON pp.id = p.payroll_profile_id
        LEFT JOIN users emp ON emp.id = pp.user_id
        LEFT JOIN users u ON u.id = p.created_by
        WHERE ($1::text IS NULL OR p.kind = $1)
          AND ($2::text IS NULL OR p.direction = $2)
          AND (
              $3::uuid IS NULL
              OR EXISTS (
                  SELECT 1
                  FROM payment_tenders pt_w
                  WHERE pt_w.payment_id = p.id
                    AND pt_w.wallet_id = $3
              )
          )
          AND (
              $4::uuid IS NULL
              OR EXISTS (
                  SELECT 1
                  FROM payment_tenders pt_m
                  WHERE pt_m.payment_id = p.id
                    AND pt_m.payment_method_id = $4
              )
          )
          AND ($5::uuid IS NULL OR p.customer_id = $5)
          AND ($6::uuid IS NULL OR p.supplier_id = $6)
          AND ($7::timestamptz IS NULL OR p.created_at >= $7)
          AND ($8::timestamptz IS NULL OR p.created_at <= $8)
          AND public.search_matches(
              $9::text[],
              concat_ws(
                  ' ',
                  p.doc_number::text,
                  'PAY-' || p.doc_number::text,
                  'PAG-' || p.doc_number::text,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment' THEN p.note
                  END,
                  c.name,
                  sup.name,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment' THEN emp.display_name
                  END,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment' THEN ps.doc_number::text
                  END,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment'
                          THEN 'PAY-' || to_char(ps.doc_number, 'FM000000')
                  END,
                  CASE
                      WHEN $10::boolean OR p.kind <> 'employee_payment'
                          THEN 'PAY-' || ps.doc_number::text
                  END,
                  (
                      SELECT string_agg(
                          concat_ws(' ', pt_q.reference_number, pt_q.note),
                          ' '
                      )
                      FROM payment_tenders pt_q
                      WHERE pt_q.payment_id = p.id
                        AND ($10::boolean OR p.kind <> 'employee_payment')
                  )
              )
          )
        ORDER BY p.created_at DESC, p.id DESC
        LIMIT $11 OFFSET $12
        "#,
        filter.kind.map(OperationalPaymentKind::as_str),
        filter.direction.map(PaymentDirection::as_str),
        filter.wallet_id,
        filter.payment_method_id,
        filter.customer_id,
        filter.supplier_id,
        filter.from,
        filter.to,
        q_pattern.as_deref(),
        can_manage_payroll,
        limit,
        offset,
    )
    .fetch_all(pool)
    .await?;

    if rows.is_empty() {
        let total = if offset == 0 {
            0
        } else {
            count_operational_payments(pool, filter, q_pattern.as_deref(), can_manage_payroll)
                .await?
        };
        return Ok(OperationalPaymentsPage {
            items: Vec::new(),
            total,
            limit,
            offset,
        });
    }

    let total = rows[0].row_total;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let mut tenders_by_payment = load_tenders_by_payment_ids(pool, &ids).await?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let (kind, direction) = parse_kind_and_direction(&row.kind, &row.direction)?;
        let is_redacted = !can_manage_payroll && kind == OperationalPaymentKind::EmployeePayment;
        let mut tenders = tenders_by_payment.remove(&row.id).unwrap_or_default();
        if is_redacted {
            for tender in &mut tenders {
                tender.reference_number = None;
                tender.note = None;
            }
        }
        let tenders_count = tenders.len() as i64;
        let payment_method_names = tenders
            .iter()
            .map(|t| t.payment_method_name.clone())
            .collect();
        let wallet_names = tenders.iter().map(|t| t.wallet_name.clone()).collect();
        let reference_numbers = tenders
            .iter()
            .filter_map(|t| t.reference_number.clone())
            .collect();

        items.push(OperationalPaymentListItem {
            id: row.id,
            doc_number: row.doc_number,
            kind,
            direction,
            total: row.total,
            customer_id: row.customer_id,
            customer_name: row.customer_name,
            supplier_id: row.supplier_id,
            supplier_name: row.supplier_name,
            sale_id: row.sale_id,
            sale_doc_number: row.sale_doc_number,
            purchase_id: row.purchase_id,
            purchase_doc_number: row.purchase_doc_number,
            credit_note_id: row.credit_note_id,
            credit_note_doc_number: row.credit_note_doc_number,
            purchase_return_id: row.purchase_return_id,
            purchase_return_doc_number: row.purchase_return_doc_number,
            expense_id: row.expense_id,
            expense_doc_number: row.expense_doc_number,
            payroll_profile_id: if is_redacted {
                None
            } else {
                row.payroll_profile_id
            },
            employee_name: if is_redacted { None } else { row.employee_name },
            payroll_settlement_id: if is_redacted {
                None
            } else {
                row.payroll_settlement_id
            },
            payroll_settlement_doc_number: if is_redacted {
                None
            } else {
                row.payroll_settlement_doc_number
            },
            tenders_count,
            payment_method_names,
            wallet_names,
            reference_numbers,
            note: if is_redacted { None } else { row.note },
            is_reversed: row.is_reversed,
            reversal_entry_id: row.reversal_entry_id,
            reversed_at: row.reversed_at,
            reversal_reason: if is_redacted {
                None
            } else {
                row.reversal_reason
            },
            operator: ActorRef::from_optional(row.operator_id, row.operator_display_name),
            created_at: row.created_at,
        });
    }

    Ok(OperationalPaymentsPage {
        items,
        total,
        limit,
        offset,
    })
}

async fn fetch_operational_payment_header<'e, E>(
    executor: E,
    id: Uuid,
) -> Result<Option<OperationalPaymentDetail>, RepoError>
where
    E: PgExecutor<'e>,
{
    let Some(row) = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.doc_number,
            p.kind,
            p.direction,
            p.total,
            p.journal_entry_id,
            p.customer_id,
            c.name AS "customer_name?",
            p.supplier_id,
            sup.name AS "supplier_name?",
            p.sale_id,
            s.doc_number AS "sale_doc_number?",
            p.purchase_id,
            pur.doc_number AS "purchase_doc_number?",
            p.credit_note_id,
            cn.doc_number AS "credit_note_doc_number?",
            p.purchase_return_id,
            pr.doc_number AS "purchase_return_doc_number?",
            p.expense_id,
            e.doc_number AS "expense_doc_number?",
            p.payroll_profile_id,
            p.payroll_settlement_id,
            ps.doc_number AS "payroll_settlement_doc_number?",
            emp.display_name AS "employee_name?",
            p.note,
            (rev.id IS NOT NULL) AS "is_reversed!",
            rev.id AS "reversal_entry_id?",
            rev.posted_at AS "reversed_at?",
            rev.note AS "reversal_reason?",
            u.id AS "operator_id?",
            u.display_name AS "operator_display_name?",
            p.created_at
        FROM payments p
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = p.journal_entry_id
        LEFT JOIN customers c ON c.id = p.customer_id
        LEFT JOIN suppliers sup ON sup.id = p.supplier_id
        LEFT JOIN sales s ON s.id = p.sale_id
        LEFT JOIN purchases pur ON pur.id = p.purchase_id
        LEFT JOIN credit_notes cn ON cn.id = p.credit_note_id
        LEFT JOIN purchase_returns pr ON pr.id = p.purchase_return_id
        LEFT JOIN expenses e ON e.id = p.expense_id
        LEFT JOIN payroll_settlements ps ON ps.id = p.payroll_settlement_id
        LEFT JOIN payroll_profiles pp ON pp.id = p.payroll_profile_id
        LEFT JOIN users emp ON emp.id = pp.user_id
        LEFT JOIN users u ON u.id = p.created_by
        WHERE p.id = $1
        "#,
        id
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };

    let (kind, direction) = parse_kind_and_direction(&row.kind, &row.direction)?;

    Ok(Some(OperationalPaymentDetail {
        id: row.id,
        doc_number: row.doc_number,
        kind,
        direction,
        total: row.total,
        journal_entry_id: row.journal_entry_id,
        customer_id: row.customer_id,
        customer_name: row.customer_name,
        supplier_id: row.supplier_id,
        supplier_name: row.supplier_name,
        sale_id: row.sale_id,
        sale_doc_number: row.sale_doc_number,
        purchase_id: row.purchase_id,
        purchase_doc_number: row.purchase_doc_number,
        credit_note_id: row.credit_note_id,
        credit_note_doc_number: row.credit_note_doc_number,
        purchase_return_id: row.purchase_return_id,
        purchase_return_doc_number: row.purchase_return_doc_number,
        expense_id: row.expense_id,
        expense_doc_number: row.expense_doc_number,
        payroll_profile_id: row.payroll_profile_id,
        employee_name: row.employee_name,
        payroll_settlement_id: row.payroll_settlement_id,
        payroll_settlement_doc_number: row.payroll_settlement_doc_number,
        note: row.note,
        is_reversed: row.is_reversed,
        reversal_entry_id: row.reversal_entry_id,
        reversed_at: row.reversed_at,
        reversal_reason: row.reversal_reason,
        operator: ActorRef::from_optional(row.operator_id, row.operator_display_name),
        created_at: row.created_at,
        tenders: Vec::new(),
    }))
}

fn redact_operational_payment_detail(
    detail: &mut OperationalPaymentDetail,
    can_manage_payroll: bool,
) {
    if can_manage_payroll || detail.kind != OperationalPaymentKind::EmployeePayment {
        return;
    }
    detail.payroll_profile_id = None;
    detail.employee_name = None;
    detail.payroll_settlement_id = None;
    detail.payroll_settlement_doc_number = None;
    detail.note = None;
    detail.reversal_reason = None;
    for tender in &mut detail.tenders {
        tender.reference_number = None;
        tender.note = None;
    }
}

/// Fetch one operational payment with its full ordered tender lines inside an
/// existing transaction or connection, or `None` when no payment matches `id`.
pub async fn get_operational_payment_in(
    conn: &mut PgConnection,
    id: Uuid,
    can_manage_payroll: bool,
) -> Result<Option<OperationalPaymentDetail>, RepoError> {
    let Some(mut detail) = fetch_operational_payment_header(&mut *conn, id).await? else {
        return Ok(None);
    };

    let mut tenders_by_payment = load_tenders_by_payment_ids(&mut *conn, &[detail.id]).await?;
    detail.tenders = tenders_by_payment.remove(&detail.id).unwrap_or_default();
    redact_operational_payment_detail(&mut detail, can_manage_payroll);
    Ok(Some(detail))
}

/// Fetch one operational payment with its full ordered tender lines, or `None`
/// when no payment matches `id`.
pub async fn get_operational_payment(
    pool: &PgPool,
    id: Uuid,
    can_manage_payroll: bool,
) -> Result<Option<OperationalPaymentDetail>, RepoError> {
    let Some(mut detail) = fetch_operational_payment_header(pool, id).await? else {
        return Ok(None);
    };

    let mut tenders_by_payment = load_tenders_by_payment_ids(pool, &[detail.id]).await?;
    detail.tenders = tenders_by_payment.remove(&detail.id).unwrap_or_default();
    redact_operational_payment_detail(&mut detail, can_manage_payroll);
    Ok(Some(detail))
}
