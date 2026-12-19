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
    AccountLock, IdempotentEntry, JournalEntrySource, JournalEntryType, JournalLineKind,
    LedgerAccountKind, MANUAL_ADJUSTMENTS_ACCOUNT_ID, NewAllocation, NewJournalEntry,
    NewJournalLine, OPERATING_EXPENSES_ACCOUNT_ID, PURCHASES_COST_ACCOUNT_ID, PartyBalance,
    PostedEntry, PostingSide, SALES_REVENUE_ACCOUNT_ID, TrialBalanceAccountRow, TrialBalanceReport,
};
pub use repository::{
    RefundableTender, allocated_tenders_for_charge, charge_line_for_document,
    charge_line_for_purchase, charge_line_for_sale, create_account, find_idempotent_entry,
    insert_allocations, lock_account, party_balance, post_entry, trial_balance,
    unapplied_credit_sources, walkin_tenders_for_sale, wallet_balance,
};
