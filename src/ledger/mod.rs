//! Unified double-entry sub-ledger core (ADR 0015).
//!
//! Owns the four accounting tables (`ledger_accounts`, `journal_entries`,
//! `journal_lines`, `ledger_allocations`) and the derived balance views
//! (`ledger_wallet_balances`, `ledger_party_balances`). Every financial event
//! across sales, purchases, credit notes, purchase returns, counterparty
//! accounts, and wallets posts balanced entries through this module.

pub mod handlers;
pub mod model;
pub mod repository;

pub use model::{
    AccountLock, EXPENSES_PAYABLE_ACCOUNT_ID, IdempotentEntry, JournalEntrySource,
    JournalEntryType, JournalLineKind, LedgerAccountKind, MANUAL_ADJUSTMENTS_ACCOUNT_ID,
    MAX_REVERSAL_REASON_LEN, NewAllocation, NewJournalEntry, NewJournalLine, NewReversal,
    OPERATING_EXPENSES_ACCOUNT_ID, PAYROLL_EXPENSES_ACCOUNT_ID, PURCHASES_COST_ACCOUNT_ID,
    PartyBalance, PostedEntry, PostingSide, ReversalError, ReversalOutcome, ReversalReasonError,
    SALES_REVENUE_ACCOUNT_ID, TrialBalanceAccountRow, TrialBalanceReport,
    normalize_reversal_reason, reversal_idempotency_hash,
};
pub use repository::{
    RefundableTender, ReturnDocumentKind, allocated_tenders_for_charge, charge_line_for_purchase,
    charge_line_for_sale, create_account, find_idempotent_entry,
    has_active_downstream_credit_refund, insert_allocations, lock_account, party_balance,
    post_entry, post_reversal, trial_balance, unapplied_credit_sources, walkin_tenders_for_sale,
    wallet_balance,
};
