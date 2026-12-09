//! Payments data access.
//!
//! The important query here is the balance: a `SUM` over the wallet's
//! movements with the sign given by `kind`, served by
//! `wallet_movements (wallet_id, created_at DESC)`. There is no balance column
//! to keep in sync, which is what makes the number trustworthy.

use rust_decimal::Decimal;
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::model::{PaymentMethod, Wallet, WalletMovement, WalletMovementKind, WalletWithBalance};
use crate::db::violated_constraint;

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("wallet not found")]
    WalletNotFound,

    #[error("the wallet is deactivated and cannot receive manual movements")]
    WalletInactive,

    #[error("payment method not found")]
    MethodNotFound,

    #[error("the name is already in use")]
    NameTaken,

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

// --- Wallets ------------------------------------------------------------

pub async fn create_wallet(pool: &PgPool, name: &str) -> Result<Uuid, RepoError> {
    let id = Uuid::now_v7();

    sqlx::query!("INSERT INTO wallets (id, name) VALUES ($1, $2)", id, name)
        .execute(pool)
        .await
        .map_err(|err| {
            if violated_constraint(&err) == Some("wallets_name_lower_unique") {
                RepoError::NameTaken
            } else {
                RepoError::Database(err)
            }
        })?;

    Ok(id)
}

pub struct WalletUpdate<'a> {
    pub name: Option<&'a str>,
    pub is_active: Option<bool>,
}

/// Update only the fields that are present. `COALESCE($n, column)` makes `NULL`
/// mean "do not touch", the same convention `update_product` uses.
pub async fn update_wallet(
    pool: &PgPool,
    id: Uuid,
    update: WalletUpdate<'_>,
) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"
        UPDATE wallets
        SET name      = COALESCE($2, name),
            is_active = COALESCE($3, is_active)
        WHERE id = $1
        "#,
        id,
        update.name,
        update.is_active,
    )
    .execute(pool)
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some("wallets_name_lower_unique") {
            RepoError::NameTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    if result.rows_affected() == 0 {
        return Err(RepoError::WalletNotFound);
    }
    Ok(())
}

/// Wallets with their calculated balance, alphabetically.
///
/// No pagination: a business has a handful of wallets, and the settings screen
/// needs all of them at once. Movements are the table that grows.
pub async fn list_wallets(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<WalletWithBalance>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT w.id,
               w.name,
               w.is_active,
               w.created_at,
               w.updated_at,
               COALESCE(SUM(
                   CASE m.kind
                       WHEN 'sale_payment' THEN m.amount
                       WHEN 'sale_refund'  THEN -m.amount
                       WHEN 'account_payment' THEN m.amount
                       WHEN 'account_payment_refund' THEN -m.amount
                       WHEN 'purchase_payment' THEN -m.amount
                       WHEN 'purchase_refund'  THEN m.amount
                       WHEN 'supplier_account_payment' THEN -m.amount
                       WHEN 'supplier_account_refund' THEN m.amount
                       WHEN 'adjustment_in' THEN m.amount
                       WHEN 'expense' THEN -m.amount
                       WHEN 'adjustment_out' THEN -m.amount
                       ELSE 0
                   END
               ), 0)::numeric(14, 2) AS "balance!: Decimal"
        FROM wallets w
        LEFT JOIN wallet_movements m ON m.wallet_id = w.id
        WHERE $1 OR w.is_active
        GROUP BY w.id, w.name, w.is_active, w.created_at, w.updated_at
        ORDER BY lower(w.name)
        "#,
        include_inactive
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| WalletWithBalance {
            wallet: Wallet {
                id: row.id,
                name: row.name,
                is_active: row.is_active,
                created_at: row.created_at,
                updated_at: row.updated_at,
            },
            balance: row.balance,
        })
        .collect())
}

pub async fn get_wallet(pool: &PgPool, id: Uuid) -> Result<WalletWithBalance, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT w.id,
               w.name,
               w.is_active,
               w.created_at,
               w.updated_at,
               COALESCE(SUM(
                   CASE m.kind
                       WHEN 'sale_payment' THEN m.amount
                       WHEN 'sale_refund'  THEN -m.amount
                       WHEN 'account_payment' THEN m.amount
                       WHEN 'account_payment_refund' THEN -m.amount
                       WHEN 'purchase_payment' THEN -m.amount
                       WHEN 'purchase_refund'  THEN m.amount
                       WHEN 'supplier_account_payment' THEN -m.amount
                       WHEN 'supplier_account_refund' THEN m.amount
                       WHEN 'adjustment_in' THEN m.amount
                       WHEN 'expense' THEN -m.amount
                       WHEN 'adjustment_out' THEN -m.amount
                       ELSE 0
                   END
               ), 0)::numeric(14, 2) AS "balance!: Decimal"
        FROM wallets w
        LEFT JOIN wallet_movements m ON m.wallet_id = w.id
        WHERE w.id = $1
        GROUP BY w.id, w.name, w.is_active, w.created_at, w.updated_at
        "#,
        id
    )
    .fetch_optional(pool)
    .await?
    .ok_or(RepoError::WalletNotFound)?;

    Ok(WalletWithBalance {
        wallet: Wallet {
            id: row.id,
            name: row.name,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        },
        balance: row.balance,
    })
}

/// Whether the wallet row exists. Read endpoints answer `404` when it does
/// not, via one primary-key lookup instead of summing the ledger.
pub async fn wallet_exists(
    executor: impl PgExecutor<'_>,
    wallet_id: Uuid,
) -> Result<bool, RepoError> {
    let found = sqlx::query!(r#"SELECT 1 AS found FROM wallets WHERE id = $1"#, wallet_id)
        .fetch_optional(executor)
        .await?;

    Ok(found.is_some())
}

// --- Payment methods ----------------------------------------------------

pub struct NewMethod<'a> {
    pub name: &'a str,
    pub wallet_id: Uuid,
}

pub async fn create_method(pool: &PgPool, new: NewMethod<'_>) -> Result<Uuid, RepoError> {
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO payment_methods (id, name, wallet_id)
        VALUES ($1, $2, $3)
        "#,
        id,
        new.name,
        new.wallet_id,
    )
    .execute(pool)
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("payment_methods_name_lower_unique") => RepoError::NameTaken,
        // The wallet does not exist. Translated so a constraint name never
        // reaches the client.
        Some("payment_methods_wallet_id_fkey") => RepoError::WalletNotFound,
        _ => RepoError::Database(err),
    })?;

    Ok(id)
}

pub struct MethodUpdate<'a> {
    pub name: Option<&'a str>,
    pub wallet_id: Option<Uuid>,
    pub is_active: Option<bool>,
}

pub async fn update_method(
    pool: &PgPool,
    id: Uuid,
    update: MethodUpdate<'_>,
) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"
        UPDATE payment_methods
        SET name      = COALESCE($2, name),
            wallet_id = COALESCE($3, wallet_id),
            is_active = COALESCE($4, is_active)
        WHERE id = $1
        "#,
        id,
        update.name,
        update.wallet_id,
        update.is_active,
    )
    .execute(pool)
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("payment_methods_name_lower_unique") => RepoError::NameTaken,
        Some("payment_methods_wallet_id_fkey") => RepoError::WalletNotFound,
        _ => RepoError::Database(err),
    })?;

    if result.rows_affected() == 0 {
        return Err(RepoError::MethodNotFound);
    }
    Ok(())
}

/// Every method, ordered by name. `include_inactive` is the history switch:
/// with it off, a method is offered only when the method and the wallet it pays
/// into are both active, so a deactivated wallet cannot appear as a destination
/// and fail only on submit. Existing documents keep resolving their method
/// through [`find_method`], which never filters.
pub async fn list_methods(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<PaymentMethod>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT pm.id,
               pm.name,
               pm.wallet_id,
               w.name AS "wallet_name!",
               w.is_active AS "wallet_is_active!",
               pm.is_active,
               pm.created_at,
               pm.updated_at
        FROM payment_methods pm
        JOIN wallets w ON w.id = pm.wallet_id
        WHERE $1 OR (pm.is_active AND w.is_active)
        ORDER BY lower(pm.name)
        "#,
        include_inactive
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| PaymentMethod {
            id: row.id,
            name: row.name,
            wallet_id: row.wallet_id,
            wallet_name: row.wallet_name,
            wallet_is_active: row.wallet_is_active,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
        .collect())
}

/// Resolve a method inside a transaction, to know which wallet it pays into and
/// whether it may still be used.
pub async fn find_method<'e, E>(executor: E, id: Uuid) -> Result<Option<PaymentMethod>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"
        SELECT pm.id,
               pm.name,
               pm.wallet_id,
               w.name AS "wallet_name!",
               w.is_active AS "wallet_is_active!",
               pm.is_active,
               pm.created_at,
               pm.updated_at
        FROM payment_methods pm
        JOIN wallets w ON w.id = pm.wallet_id
        WHERE pm.id = $1
        "#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|row| PaymentMethod {
        id: row.id,
        name: row.name,
        wallet_id: row.wallet_id,
        wallet_name: row.wallet_name,
        wallet_is_active: row.wallet_is_active,
        is_active: row.is_active,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }))
}

// --- Wallet movements ---------------------------------------------------

pub struct NewWalletMovement<'a> {
    pub wallet_id: Uuid,
    pub kind: WalletMovementKind,
    pub amount: Decimal,
    pub sale_id: Option<Uuid>,
    /// The purchase paid by a `purchase_payment` or refunded by a
    /// `purchase_refund`; `None` for every other kind.
    pub purchase_id: Option<Uuid>,
    pub payment_method_id: Option<Uuid>,
    /// The credit note that caused a `sale_refund`; `None` for every other kind.
    pub credit_note_id: Option<Uuid>,
    /// The purchase return that caused a `purchase_refund`; `None` for every
    /// other kind.
    pub purchase_return_id: Option<Uuid>,
    /// The customer an `account_payment` or `account_payment_refund` belongs to;
    /// `None` for every other kind, enforced by the
    /// `wallet_movements_customer_link_only_for_account_kinds` constraint.
    pub customer_id: Option<Uuid>,
    /// The supplier a `supplier_account_payment` or `supplier_account_refund`
    /// belongs to; `None` for every other kind, enforced by the
    /// `wallet_movements_supplier_link_only_for_account_kinds` constraint.
    pub supplier_id: Option<Uuid>,
    pub note: Option<&'a str>,
    pub created_by: Option<Uuid>,
}

/// Insert one ledger line.
///
/// Generic over the executor so the sale completion can pass its transaction:
/// the stock movements, the `sales` update and this insert must commit together
/// or not at all.
pub async fn insert_movement<'e, E>(
    executor: E,
    new: NewWalletMovement<'_>,
) -> Result<Uuid, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO wallet_movements
            (id, wallet_id, kind, amount, sale_id, purchase_id, payment_method_id, credit_note_id,
             purchase_return_id, customer_id, supplier_id, note, created_by)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
        "#,
        id,
        new.wallet_id,
        new.kind as WalletMovementKind,
        new.amount,
        new.sale_id,
        new.purchase_id,
        new.payment_method_id,
        new.credit_note_id,
        new.purchase_return_id,
        new.customer_id,
        new.supplier_id,
        new.note,
        new.created_by,
    )
    .execute(executor)
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("wallet_movements_wallet_id_fkey") => RepoError::WalletNotFound,
        Some("wallet_movements_payment_method_id_fkey") => RepoError::MethodNotFound,
        _ => RepoError::Database(err),
    })?;

    Ok(id)
}

/// Insert a manual wallet movement inside a transaction that locks the wallet
/// row `FOR SHARE`, preventing a concurrent deactivation from racing past the
/// `is_active` check.
pub async fn insert_manual_movement(
    pool: &PgPool,
    new: NewWalletMovement<'_>,
) -> Result<Uuid, RepoError> {
    let mut tx = pool.begin().await?;

    let is_active = sqlx::query_scalar!(
        "SELECT is_active FROM wallets WHERE id = $1 FOR SHARE",
        new.wallet_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::WalletNotFound)?;

    if !is_active {
        return Err(RepoError::WalletInactive);
    }

    let id = insert_movement(&mut *tx, new).await?;
    tx.commit().await?;
    Ok(id)
}

/// The wallet's ledger, newest first, paged by keyset cursor.
///
/// `before_id` is the id of the last row the caller received. It is resolved
/// first by one primary-key probe that carries the wallet predicate itself:
/// a cursor naming another wallet's row — or no row at all — resolves to
/// nothing, and the answer is an empty page, which is the honest answer: the
/// caller is holding a position this ledger does not contain.
///
/// The page statements then compare the row constructor `(created_at, id)`
/// against the resolved pair as two scalar parameters. That form is an index
/// range on `wallet_movements_wallet_created_id_idx` in a custom or a
/// generic plan alike — an `OFFSET` would rescan every row above the cursor,
/// and a subquery behind an `IS NULL OR` guard cannot be constant-folded in
/// a cached generic plan, so the deep page would filter from the wallet's
/// newest row again.
pub async fn list_movements(
    pool: &PgPool,
    wallet_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<Vec<WalletMovement>, RepoError> {
    let movements = match before_id {
        // First page: no cursor in the WHERE at all.
        None => sqlx::query!(
            r#"
            SELECT m.id,
                   m.wallet_id,
                   m.kind AS "kind: WalletMovementKind",
                   m.amount,
                   m.sale_id,
                   m.purchase_id,
                   m.payment_method_id,
                   m.note,
                   m.created_by,
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?",
                   m.created_at
            FROM wallet_movements m
            LEFT JOIN users u ON u.id = m.created_by
            WHERE m.wallet_id = $1
            ORDER BY m.created_at DESC, m.id DESC
            LIMIT $2
            "#,
            wallet_id,
            limit
        )
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| WalletMovement {
            id: row.id,
            wallet_id: row.wallet_id,
            kind: row.kind,
            amount: row.amount,
            sale_id: row.sale_id,
            purchase_id: row.purchase_id,
            payment_method_id: row.payment_method_id,
            note: row.note,
            created_by: row.created_by,
            operator: crate::auth::ActorRef::from_optional(
                row.operator_id,
                row.operator_display_name,
            ),
            created_at: row.created_at,
        })
        .collect(),

        // Cursor page: `before_id` is resolved first by one primary-key
        // probe that carries the wallet predicate, so a row of another
        // wallet — or no row at all — resolves to nothing, and the answer is
        // an empty page, not a page.
        Some(before_id) => {
            let Some(cursor) = sqlx::query!(
                r#"
                SELECT created_at, id
                FROM wallet_movements
                WHERE id = $1 AND wallet_id = $2
                "#,
                before_id,
                wallet_id,
            )
            .fetch_optional(pool)
            .await?
            else {
                return Ok(Vec::new());
            };

            sqlx::query!(
                r#"
                SELECT m.id,
                       m.wallet_id,
                       m.kind AS "kind: WalletMovementKind",
                       m.amount,
                       m.sale_id,
                       m.purchase_id,
                       m.payment_method_id,
                       m.note,
                       m.created_by,
                       u.id AS "operator_id?",
                       u.display_name AS "operator_display_name?",
                       m.created_at
                FROM wallet_movements m
                LEFT JOIN users u ON u.id = m.created_by
                WHERE m.wallet_id = $1
                  AND (m.created_at, m.id) < ($2, $3)
                ORDER BY m.created_at DESC, m.id DESC
                LIMIT $4
                "#,
                wallet_id,
                cursor.created_at,
                cursor.id,
                limit
            )
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|row| WalletMovement {
                id: row.id,
                wallet_id: row.wallet_id,
                kind: row.kind,
                amount: row.amount,
                sale_id: row.sale_id,
                purchase_id: row.purchase_id,
                payment_method_id: row.payment_method_id,
                note: row.note,
                created_by: row.created_by,
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.created_at,
            })
            .collect()
        }
    };

    Ok(movements)
}
