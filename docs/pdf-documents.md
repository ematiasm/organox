---
title: PDF documents
owner: maintainers
sources:
  - src/pdf/**
  - src/business_profile/**
  - migrations/0009_business_profile_document_footer.sql
  - migrations/0011_debit_notes.sql
  - frontend/src/lib/pdf.ts
  - frontend/src/lib/components/pdf-actions.svelte
  - tests/pdf_sales.rs
  - tests/pdf_commercial.rs
  - tests/pdf_treasury_expenses.rs
  - tests/pdf_payroll.rs
  - tests/pdf_debit_notes.rs
verified: a1ad92f
status: current
---

# PDF documents

## The idea

Every individual business document in Organox can be rendered on demand as a
PDF from the same authenticated HTTP API that serves its JSON. Generation uses
embedded Typst (`typst` + `typst-pdf`): no sidecar process, no Docker runtime
change, and no files written to disk or object storage. A request fetches the
document through the same domain service and authorization guard as its `GET`
endpoint, formats a localized JSON payload in Rust, compiles an embedded Typst
template, and streams the bytes back.

The design choices are consistent across all eleven documents:

- **On demand, nothing stored.** Re-rendering a document reflects the current
  public letterhead and settings, not a stored snapshot of the PDF.
- **Only confirmed documents, never drafts.** Where the domain has a draft
  status, requesting its PDF answers `409 Conflict`.
- **Void, cancelled and reversed documents still print.** They keep the same
  endpoint and render a diagonal localized watermark instead of being hidden.
- **Public letterhead only.** Every PDF reads the business profile through
  `load_public_letterhead`, which excludes all `bank_*` columns.
- **A4, plus 80 mm thermal tickets where the workflow asks for them.** Sales,
  customer receipts and debit notes support both; the other eight documents are
  A4 only.
- **`en` and `es` locales** for labels, document-number prefixes, money,
  quantities, dates, times, timezone and hour format.
- **Print and Download PDF actions in the browser** from the same PDF endpoint.

## Architecture

### Rust engine (`src/pdf/`)

| Module | Responsibility |
|---|---|
| `src/pdf/world.rs` | Minimal `OrganoxWorld` implementing Typst's `World`, embedded templates, cached fonts and PDF compilation |
| `src/pdf/http.rs` | Shared query contract (`PdfQuery`), `PdfContext`, response headers and filename sanitization |
| `src/pdf/format.rs` | Locale-aware money, quantity, date, datetime and document-number formatting |
| `src/pdf/i18n.rs` | Localized labels, standard notice and watermark words |
| `src/pdf/commercial.rs` | Shared A4 commercial payload builder and optional signature block |
| `src/pdf/sales.rs` | Sale payload and A4/80 mm renderers |
| `src/pdf/debit_notes.rs` | Debit note payload and A4/80 mm renderers |
| `src/pdf/purchases.rs`, `purchase_orders.rs`, `credit_notes.rs`, `purchase_returns.rs` | Commercial document payloads |
| `src/pdf/treasury.rs` | Operational payments, customer receipts (including debit-note allocations and price-update breakdowns) and supplier payments |
| `src/pdf/expenses.rs` | Expense payload |
| `src/pdf/payroll_settlements.rs` | Owner-only payroll settlement payload and signature block |

`OrganoxWorld` is self-contained:

- **Templates are compiled in.** `include_str!` embeds every template under
  `src/pdf/templates/` (`_common.typ` with the shared price-update breakdown
  partial, `_base_a4.typ`, `_base_ticket80.typ`, `commercial_a4.typ`,
  `sale_a4.typ`, `sale_ticket80.typ`, `debit_note_a4.typ`,
  `debit_note_ticket80.typ`, and the remaining commercial/expense/payroll
  layouts). The world serves them from an in-memory virtual filesystem; there
  is no template directory at runtime.
- **Fonts are parsed once.** `typst_assets::fonts()` is parsed into a static
  `LazyLock<Vec<Font>>` and its `FontBook` into a second `LazyLock`, shared by
  every request.
- **Compilation runs off the async runtime.** `render_pdf` acquires a process
  semaphore (2–4 permits based on available parallelism) and executes the
  synchronous compile/export in `tokio::task::spawn_blocking`.
- **The payload crosses through `sys.inputs`.** Rust builds a pre-formatted,
  localized JSON object (all money, quantities, dates and labels already
  rendered) and passes it as `sys.inputs.payload`. Templates only lay out
  fields; business logic, rounding and formatting stay in Rust and are unit
  tested there.
- **The logo is optional in-memory bytes.** When the public letterhead carries
  a logo, the world exposes it at a virtual path chosen by its stored MIME
  type (`/logo.png`, `/logo.jpg` or `/logo.webp`) and injects `logo_path` into
  the payload. PNG, JPEG and WebP are supported; no logo means no image block.

### Letterhead, notice and footer

`resolve_pdf_context` loads two things per request:

1. `business_profile::service::load_public_letterhead`, a projection selecting
   only `trade_name`, `legal_name`, `address`, `phone`, `email`, `tax_id`,
   `document_footer`, `logo_data` and `logo_content_type`.
2. General settings: `locale`, `timezone` and `time_format`.

`PublicLetterhead` has no bank fields, and the repository query never selects
`bank_name`, `bank_account`, `bank_account_holder` or `bank_note`. That is the
privacy boundary for every generated PDF; integration tests populate those
columns with sentinel values and assert they never appear in payloads, raw PDF
bytes or extracted text. See [business-profile.md](business-profile.md).

Layout chrome comes from `src/pdf/templates/_common.typ`:

- **Letterhead:** optional logo (A4 32×22 mm box; ticket 68×15 mm centered
  box), trade name, legal name when different, tax ID label and contact line
  (`address · phone · email`). Absent fields are omitted.
- **Document header:** localized title, status badge and document number.
- **Footer:** on every page of an A4 document, and once at the bottom of a
  ticket:
  - the localized standard non-fiscal notice — `Internal document — Not a tax
    invoice` / `Comprobante interno — No válido como factura`;
  - the custom `document_footer` when configured;
  - the emission timestamp formatted in the store timezone (`Issued:` /
    `Emitido:`);
  - page `X / Y` on A4 (ticket 80 mm has no page counter).
- **Signature block:** optional two-column block with a line, label and
  optional name. Only payroll settlements use it today (employer and
  employee).
- **Watermark:** a rotated, semi-transparent diagonal word placed behind the
  content when the payload carries one.

### Formatting and localization

`src/pdf/format.rs` mirrors the presentation rules in
`frontend/src/lib/i18n/core.ts` (`en-US` / `es-AR`):

| Value | English (`en`) | Spanish (`es`) |
|---|---|---|
| Money | `1,500.50` | `1.500,50` |
| Quantity | `1,234.5` (up to 3 decimals, trailing zeros trimmed) | `1.234,5` |
| Calendar date | `Apr 15, 2026` | `15 de abr de 2026` |
| Datetime (`Auto`) | `3/5/24, 1:05 PM` (12-hour) | `5/3/24, 13:05` (24-hour) |
| Datetime (`H12`) | `3/5/24, 1:05 PM` | `5/3/24, 1:05 p. m.` |
| Datetime (`H23`) | `3/5/24, 13:05` | `5/3/24, 13:05` |

Money has grouped thousands, two decimals and no currency symbol. Timestamps
are converted from UTC to `app_settings.timezone` with `chrono-tz`; an
unrecognized timezone falls back to UTC. `app_settings.time_format` is `auto`
(locale convention: 12-hour English, 24-hour Spanish), `h12` or `h23`.

Document-number formatting (`format_doc_number`) uses localized prefixes:

| Document kind | English | Spanish |
|---|---|---|
| Sale | `S-42` | `V-42` |
| Purchase | `P-108` | `C-108` |
| Credit note | `CN-7` | `NC-7` |
| Debit note | `DN-7` | `ND-7` |
| Purchase return | `PR-3` | `DP-3` |
| Operational payment / customer receipt / supplier payment | `PAY-12` | `PAG-12` |
| Expense | `EXP-000001` | `EXP-000001` |
| Payroll settlement | `PAY-000001` | `PAY-000001` |
| Purchase order | `#42` | `N.º 42` |

Filenames are sanitized to safe ASCII (`[A-Za-z0-9._-]`) and always end in
`.pdf`. Purchase orders therefore download as `42.pdf` (`#42`) and `N.42.pdf`
(`N.º 42`); a filename with nothing safe left becomes `document.pdf`.

## HTTP contract

Every PDF endpoint follows the same contract, implemented once in
`src/pdf/http.rs`.

### Route shape and query parameters

```text
GET /api/v1/<document>/{id}/pdf
```

Nested documents include their parent id:

```text
GET /api/v1/customers/{id}/receipts/{receipt_id}/pdf
GET /api/v1/customers/{id}/debit-notes/{debit_note_id}/pdf
GET /api/v1/suppliers/{id}/payments/{payment_id}/pdf
```

| Query parameter | Values | Default | Behavior |
|---|---|---|---|
| `format` | `a4`, `ticket80` | `a4` | `ticket80` is accepted only by sales, customer receipts and debit notes; requesting it elsewhere is `400 Bad Request` |
| `disposition` | `inline`, `attachment` | `inline` | Controls the `Content-Disposition` type |
| `lang` | `en`, `es` | `app_settings.locale` | Overrides the document language for this request; any other value is `400` |

Malformed query values (unknown `format`, `disposition` or `lang`) are rejected
by the query extractor with `400 Bad Request` before rendering.

### Response headers

A successful response carries:

```text
Content-Type: application/pdf
Content-Disposition: <inline|attachment>; filename="<sanitized-doc-number>.pdf"
X-Content-Type-Options: nosniff
Cache-Control: private, no-store
```

The filename comes from the localized document number (or a stable fallback
such as `sale-<uuid>` when a document has no number), passed through
`sanitize_pdf_filename`. `Cache-Control: private, no-store` keeps generated
documents out of shared caches and browser history caches.

### Errors

| Status | Meaning |
|---|---|
| `400 Bad Request` | Invalid query value, or `format=ticket80` on an A4-only document |
| `401 Unauthorized` | No valid session |
| `403 Forbidden` | Role cannot read the document (payroll settlements are owner-only) |
| `404 Not Found` | Document does not exist, or a nested receipt/payment does not belong to the parent id |
| `409 Conflict` | Document is a draft and cannot be exported (sales, purchases, purchase orders) |
| `500 Internal Server Error` | Unexpected render or storage failure |

Errors use the standard RFC 7807 problem document (`application/problem+json`)
from `docs/api/README.md`; no PDF bytes are returned on an error.

### Draft blocking and watermarks

A document with a draft lifecycle is blocked with `409 Conflict`:

- sales (`status = draft`);
- purchases (`status = draft`);
- purchase orders (`status = draft`).

Credit notes, debit notes, purchase returns, operational payments/receipts,
supplier payments, expenses and payroll settlements have no draft status in
their domain models, so their PDFs are available for every persisted state.

Voided, cancelled and reversed documents remain printable and carry a
localized diagonal watermark:

| Condition | Watermark (en / es) |
|---|---|
| Expense voided; payroll settlement voided | `VOID` / `ANULADO` |
| Purchase order cancelled | `CANCELLED` / `CANCELADO` |
| Credit note reversed; debit note reversed; purchase return reversed; operational payment reversed; customer receipt reversed; supplier payment reversed | `REVERSED` / `REVERTIDO` |

Sales and purchases have no void/cancel state in their current lifecycles
(their statuses are `draft` / `completed`), so no watermark path exists for
them; corrections are separate documents (credit notes, purchase returns,
reversals).

## Endpoint matrix

All paths below are under `/api/v1`. Unless noted, authentication is any
authenticated session (`owner` or `manager`), matching the document's `GET`
endpoint. Every PDF uses the public letterhead/logo, standard notice, custom
`document_footer`, emission timestamp and locale formatting described above.

| # | Document | Route | Formats | Auth / redaction | Draft / status | Watermark | Special content |
|---|---|---|---|---|---|---|---|
| 1 | Sale | `GET /sales/{id}/pdf` | A4 + `ticket80` | Any authenticated | `draft` → `409`; statuses `draft`, `completed` | None (no void/cancel state) | Frozen customer name/tax ID (walk-in fallback), operator, completed timestamp, optional due date, line items (name, SKU, unit, qty, unit price, subtotal), total, tenders (method, amount, reference, note; wallet printed on A4 and omitted on ticket), `on_account`, linked `payment_doc_number`; ticket uses compact items and summary |
| 2 | Purchase | `GET /purchases/{id}/pdf` | A4 only (`ticket80` → `400`) | Any authenticated | `draft` → `409`; statuses `draft`, `completed` | None (no void state) | Supplier name/tax ID, operator, purchase date, due date, external reference, items (name, SKU, qty, unit cost, subtotal), total, upfront tenders (method, wallet, amount, reference, note), `on_account`, `payment_doc_number`, note |
| 3 | Purchase order | `GET /purchase-orders/{id}/pdf` | A4 only (`ticket80` → `400`) | Any authenticated | `draft` → `409`; statuses `draft`, `confirmed`, `converted`, `cancelled` | `cancelled` → `CANCELLED` / `CANCELADO` | Supplier name/tax ID, operator, created timestamp, confirmed/cancelled/converted timestamps when present, items (name, SKU, ordered qty, unit cost, subtotal), total, note |
| 4 | Credit note | `GET /credit-notes/{id}/pdf` | A4 only (`ticket80` → `400`) | Any authenticated | No draft state; issuable/reversed | `is_reversed` → `REVERSED` / `REVERTIDO` | Parent sale reference, customer snapshot from parent sale (walk-in fallback), operator, created timestamp, returned items, total, debt cancelled, credit granted, refunds (method, wallet, amount), `payment_doc_number`, reason, reversed-at/reversal-reason metadata when reversed |
| 5 | Purchase return | `GET /purchase-returns/{id}/pdf` | A4 only (`ticket80` → `400`) | Any authenticated | No draft state; issuable/reversed | `is_reversed` → `REVERSED` / `REVERTIDO` | Parent purchase reference, supplier name/tax ID, operator, created timestamp, returned items, total, debt cancelled, credit granted, refunds (method, wallet, amount), `payment_doc_number`, reason, reversed-at/reversal-reason metadata when reversed |
| 6 | Operational payment | `GET /payments/{id}/pdf` | A4 only (`ticket80` → `400`) | Any authenticated; same `employee_payment` redaction as `GET /payments/{id}` | No draft state | `is_reversed` → `REVERSED` / `REVERTIDO` | Payment kind/direction, customer/supplier/employee party, linked document numbers (sale, purchase, credit note, purchase return, expense, payroll settlement), operator, timestamp, note, total, tenders (method, wallet, amount, reference, note), reversed-at/reason. For a `manager` on `employee_payment`, employee identity, payroll links, notes, reversal reason and tender reference/note are redacted; real totals, tenders (method/wallet/amount), doc number and watermark remain |
| 7 | Customer receipt | `GET /customers/{id}/receipts/{receipt_id}/pdf` | A4 + `ticket80` | Any authenticated; tenders loaded through the operational payment read with role-based redaction | No draft state | `is_reversed` → `REVERSED` / `REVERTIDO` | Customer name/tax ID, available credit, operator, timestamp, reference, note, allocations table (sale document, or `DN-m (S-n)` / `ND-m (V-n)` when the allocation targets a debit note, plus amount), itemized `price_updates` breakdown per allocated debit note (product, quantity, unpaid share, previous → new price, delta, total), amount, allocated total, tenders (method, wallet, amount, reference, note), reversed-at/reason; `404` when the receipt is not under that customer |
| 8 | Supplier payment | `GET /suppliers/{id}/payments/{payment_id}/pdf` | A4 only (`ticket80` → `400`) | Any authenticated; tenders loaded with role-based redaction | No draft state | `is_reversed` → `REVERSED` / `REVERTIDO` | Supplier name/tax ID, operator, timestamp, reference, note, allocations table (purchase document, amount), amount, allocated total, tenders (method, wallet, amount, reference, note), reversed-at/reason; `404` on parent/payment mismatch |
| 9 | Expense | `GET /expenses/{id}/pdf` | A4 only (`ticket80` → `400`) | Any authenticated | No draft state; statuses `pending`, `partial`, `paid`, `voided` | Voided → `VOID` / `ANULADO` | Category, payee, supplier when present, document type, external reference, description, expense date, due date, operator, note, total/paid/outstanding, payment records with kind, doc number, tenders, notes and reversal details for reversed payments |
| 10 | Payroll settlement | `GET /payroll/settlements/{id}/pdf` | A4 only (`ticket80` → `400`) | **Owner-only** (`manager` → `403`, via `require_payroll_access`) | No draft state; derived statuses `pending`, `partial`, `paid`, `voided` | Voided → `VOID` / `ANULADO` | Employee display name and username, period start/end, settlement date, optional due date, operator, note, base amount, addition/deduction items and totals, net/paid/outstanding, payment list with status/tenders/note/reversal metadata, advance and payment allocations with active/reversed state, voided-at/reason, and employer/employee signature block |
| 11 | Debit note | `GET /customers/{id}/debit-notes/{debit_note_id}/pdf` | A4 + `ticket80` | Any authenticated | No draft state; issuable/reversed | `is_reversed` → `REVERSED` / `REVERTIDO` | Origin sale reference, customer name/tax ID frozen on the note, operator, created timestamp, trigger source (`receipt`, manual customer, manual batch), unpaid share percent, note, price-update items (product, SKU, quantity, previous price, new price, delta), total, reversed-at/reversal-reason metadata when reversed; `404` when the note does not belong to that customer |

Notes on filenames and localization in the matrix:

- Sale numbers localize (`S-42` / `V-42`), as do purchase (`P-108` / `C-108`),
  credit note (`CN-7` / `NC-7`), debit note (`DN-7` / `ND-7`), purchase return
  (`PR-3` / `DP-3`), payment (`PAY-12` / `PAG-12`), and purchase order (`#42` /
  `N.º 42`). Expenses (`EXP-000001`) and payroll settlements (`PAY-000001`) keep
  the same prefix in both locales.
- A customer receipt or supplier payment without an operational payment header
  falls back to a stable `receipt-<entry-uuid>` / `payment-<entry-uuid>`
  filename base.
- The `lang` override affects every label, prefix, notice, watermark and
  formatted value in the document, not just the filename.

## Frontend Print and Download UX

The browser uses the **same PDF endpoints** for on-screen printing and file
downloads; there is no second rendering path.

### `frontend/src/lib/pdf.ts`

A single utility module owns URL construction, fetch/error handling, Blob
download and iframe print lifecycle:

- **Path helpers:** `salePdfPath`, `commercialPdfPath(kind, id)`,
  `paymentPdfPath`, `customerReceiptPdfPath`, `customerDebitNotePdfPath`,
  `supplierPaymentPdfPath`, `expensePdfPath`, `payrollSettlementPdfPath`.
- **`isCommercialPdfAvailable(kind, status)`:** hides actions for drafts —
  purchases only when `completed`, purchase orders for `confirmed`,
  `converted` or `cancelled` (not `draft`), and credit notes / purchase returns
  always (they have no draft state).
- **`buildPdfUrl`:** appends `format`, `disposition` and `lang` without
  depending on `window.location`.
- **`fetchPdfBlob`:** `fetch` with `credentials: 'same-origin'` so the session
  cookie travels; reads the `Content-Disposition` filename; turns RFC 7807
  error bodies into `ApiError`; redirects to `/login` on `401` unless
  suppressed.
- **`downloadPdf`:** requests `disposition=attachment`, creates an object URL
  and a hidden temporary anchor with `download="<filename>"`, clicks it and
  removes it, revoking the URL after a short delay. HTTP errors stay
  inspectable instead of navigating the tab onto an error payload.
- **`printPdf`:** requests `disposition=inline`, loads the Blob into a hidden
  fixed-position zero-size `<iframe>`, calls `focus()` and
  `contentWindow.print()`, then cleans up the iframe and object URL on
  `afterprint` or after a 60-second safety timer (configurable for tests).

Unit tests for this module live in `frontend/src/lib/pdf.test.ts`.

### `PdfActions` component

`frontend/src/lib/components/pdf-actions.svelte` renders the reusable
controls:

- **Print** (`pdf.print`), calling `printPdf` with `lang=currentLocale()`.
- **Download PDF** (`pdf.download`), calling `downloadPdf` with
  `lang=currentLocale()` and a `filename` fallback.
- **A4 / Ticket 80 mm** toggle (`supportsTicket80`) when the endpoint supports
  both formats; A4-only documents show no toggle. The format defaults to the
  caller's `defaultFormat` (A4 generally, `ticket80` on the POS receipt).
- Buttons show a busy state while a request runs and surface errors as a
  toast; a `401` is left to the standard login redirect.

Wiring across the app:

| Surface | Document | Formats / behavior |
|---|---|---|
| POS post-sale receipt | Sale | Ticket 80 mm by default, A4 switch available |
| Sales detail sheet, account document dialog, movement detail | Sale | A4 default with Ticket 80 mm switch; hidden while `draft` |
| Purchases drawer/detail, purchase return dialog/page, account document dialog, movement detail | Purchase, purchase return | A4 only; purchase actions hidden while `draft`; return actions always available |
| Orders detail | Purchase order | A4 only; hidden while `draft` |
| Credit note page and account dialog | Credit note | A4 only; available after reversal (watermark) |
| Operational payment drawer | Operational payment | A4 only |
| Account document dialog (customer receipt) | Customer receipt | A4 default with Ticket 80 mm switch; shows `DN-` allocations and the price-update breakdown when present |
| Account document dialog (debit note) | Debit note | A4 default with Ticket 80 mm switch; available after reversal (watermark) |
| Account document dialog (supplier payment) | Supplier payment | A4 only |
| Expense detail drawer and movement detail | Expense | A4 only |
| Payroll settlement detail drawer | Payroll settlement | A4 only, owner-only workspace |

Drafts have no PDF action at all because the component is not rendered for
them. Voided, cancelled or reversed documents keep the actions visible and
print/download the watermarked document; nothing in the UI suppresses a
reversed or voided document's PDF. The hidden action is driven by the
document's own status gate, not by the watermark.

## Testing and verification

- **Rust unit tests inside `src/pdf/`** cover the Typst world (template
  embedding, cached fonts, PNG/JPEG/WebP logos, layout bounds, watermarks,
  signatures), payload builders for every document, formatting/localization
  and filename/header helpers.
- **Integration tests:**
  - `tests/pdf_sales.rs` — headers, formats, draft `409`, `lang` override,
    logo formats, full sale content, public letterhead and no `bank_*` leaks.
  - `tests/pdf_commercial.rs` — purchases, purchase orders, credit notes and
    purchase returns: A4-only `400`, draft `409`, watermarks, localization,
    parent references, refunds and privacy.
  - `tests/pdf_treasury_expenses.rs` — operational payments (including
    `manager` redaction on `employee_payment`), customer receipts A4/ticket80
    (including `DN-` / `ND-` allocation formatting and the itemized price-update
    breakdown), supplier payments, expenses, reversals/void watermark and
    privacy.
  - `tests/pdf_payroll.rs` — owner-only `403` for managers, A4-only `400`,
    content/localization/signature block, void watermark and settings-locale
    fallback.
  - `tests/pdf_debit_notes.rs` — unauthenticated `401`, unknown/wrong-customer
    `404`, A4 and `ticket80` rendering, English/Spanish prefixes and content,
    reversal watermark/metadata and PDF response headers.
  - `tests/business_profile.rs` — `document_footer` validation/round-trip and
    the `load_public_letterhead` projection excluding bank fields.
- **Text extraction requirement:** integration tests that assert rendered text
  shell out to `pdftotext` (Poppler), so the binary must be installed on the
  test host; a missing or failing binary fails the test rather than silently
  skipping its content assertions.
- **Frontend unit tests:** `frontend/src/lib/pdf.test.ts` covers URL building,
  filename parsing, download anchor/blob handling, iframe print cleanup and
  commercial availability gates.
- **Playwright E2E:** `frontend/e2e/pdf-documents.spec.ts` seeds a payroll
  settlement, checks the PDF endpoint contract (200, `application/pdf`,
  inline/attachment disposition, security/cache headers, `%PDF-` bytes,
  `ticket80` `400` problem, `lang=es` download, manager `403`) and exercises
  the real drawer Download PDF action and filename.

Run the focused checks with:

```bash
npm --prefix frontend run check
npm --prefix frontend test
scripts/e2e.sh pdf-documents
```

`make check` runs the full Rust and frontend gates, and `make e2e` (or
`make e2e PROBE=pdf-documents`) runs the browser suite against an ephemeral
database. Relative links in documentation are checked separately; the
repository has no docs-check script (`docs/README.md`).

## Related documents

- [Business profile](business-profile.md) — profile fields, logo and the public
  letterhead projection.
- [Sales](sales.md), [payroll](payroll.md), [expenses](expenses.md),
  [payments](payments.md), [purchases](purchases.md),
  [purchase-returns](purchase-returns.md), [credit-notes](credit-notes.md),
  [customer-accounts](customer-accounts.md),
  [supplier-accounts](supplier-accounts.md).
- [Data model](data-model.md) — `business_profile`, `app_settings` and
  timestamps.
