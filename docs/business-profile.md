---
title: Business profile
owner: maintainers
sources:
  - src/business_profile/**
  - src/auth/handlers.rs
  - migrations/0001_init.sql
  - migrations/0009_business_profile_document_footer.sql
  - frontend/src/lib/business-profile-fields.ts
  - frontend/src/lib/components/business-profile-fields.svelte
  - frontend/src/lib/components/system-business-tab.svelte
  - frontend/src/lib/business-logo.ts
  - tests/business_profile.rs
verified: a1ad92f
status: current
---

# Business profile

## The idea

`business_profile` is a singleton row (`id boolean PRIMARY KEY CHECK (id)`)
holding the identity, contact, bank and document-presentation settings of the
single business this deployment serves. Every field is optional: an untouched
profile stores `NULL` everywhere, and the API returns `null` for absent fields.

The profile is split into three access surfaces:

- **The text profile** (`GET`/`PATCH /api/v1/business-profile`) is owner-only.
  It carries the owner-only bank fields, so a `manager` receives `403` instead
  of a redacted profile.
- **The logo bytes** (`GET`/`PUT`/`DELETE /api/v1/business-profile/logo`) split
  read and write: upload and delete are owner-only, while any authenticated
  user may read the image because the app shell shows it and it contains no
  bank data.
- **The public letterhead projection** (`load_public_letterhead`) is internal
  and used by PDF generation. It selects only the public identity fields and
  the optional logo; it never reads or exposes any `bank_*` column.

The first-run `/setup` request can also populate the same profile fields
atomically with the initial owner (see [auth.md](auth.md)).

## Fields and storage

All text fields are trimmed, blank strings normalize to `NULL`, and control
characters are rejected. Lengths are character counts, enforced by the service
and backed by column constraints in
`migrations/0001_init.sql` and
`migrations/0009_business_profile_document_footer.sql`.

| Field | Limit | Visibility | Notes |
|---|---|---|---|
| `trade_name` | 200 | Public letterhead | Store name shown first in PDF letterheads |
| `legal_name` | 200 | Public letterhead | Printed when it differs from `trade_name` |
| `tax_id` | 32 | Public letterhead | Tax identifier printed with the localized label |
| `address` | 500 | Public letterhead | Free-text store address |
| `phone` | 40 | Public letterhead | Free-text contact phone |
| `email` | 254 | Public letterhead | Normalized to lowercase with the shared auth email rule |
| `document_footer` | 300 | Public letterhead | Optional custom text printed on generated PDFs below the standard notice |
| `bank_name` | 120 | Owner-only profile | Never part of the public letterhead or a PDF |
| `bank_account` | 64 | Owner-only profile | Account identifier, CBU or alias; never printed on a PDF |
| `bank_account_holder` | 200 | Owner-only profile | Never part of the public letterhead or a PDF |
| `bank_note` | 500 | Owner-only profile | Never part of the public letterhead or a PDF |
| `logo_data` / `logo_content_type` | 512 KiB | Logo endpoint | Both `NULL` or both set; PNG, JPEG or WebP detected from magic bytes |

`document_footer` was added by
`migrations/0009_business_profile_document_footer.sql` as nullable `text` with
`CHECK (char_length(document_footer) <= 300)`. It is exposed on the profile
API (`GET`/`PATCH` and `/setup`) and appears in the PDF footer through
[load_public_letterhead](#public-letterhead-and-pdf-privacy). The standard
non-fiscal notice (`Internal document — Not a tax invoice` /
`Comprobante interno — No válido como factura`) is always rendered separately;
`document_footer` is additional operator copy.

The logo is a separate pair of columns on the same row:
`logo_data bytea` and magic-byte-detected `logo_content_type`. The client
downscales uploads to at most 512×512 before sending
(`frontend/src/lib/business-logo.ts`), and the server independently enforces
the 512 KiB cap and accepts only PNG, JPEG or WebP magic bytes; SVG and other
types are rejected. Profile reads never select the blob: they return
`has_logo` computed as `logo_data IS NOT NULL`.

## Public letterhead and PDF privacy

`src/business_profile/repository.rs:load_public_letterhead` is the single
boundary every generated PDF reads through. Its SQL selects only:

```text
trade_name, legal_name, address, phone, email, tax_id,
document_footer, logo_data, logo_content_type
```

It becomes `PublicLetterhead` in `src/business_profile/model.rs`, which has no
bank fields at all. `src/pdf/http.rs:resolve_pdf_context` calls
`business_profile::service::load_public_letterhead` for every PDF request.

**PDFs use `load_public_letterhead` and never expose `bank_name`,
`bank_account`, `bank_account_holder` or `bank_note`.** Integration tests
(`tests/pdf_sales.rs`, `tests/pdf_commercial.rs`,
`tests/pdf_treasury_expenses.rs`, `tests/pdf_payroll.rs`) populate sentinel
bank values and assert they never appear in payloads, raw PDF bytes or
extracted PDF text. See [pdf-documents.md](pdf-documents.md) for rendering.

## API

All routes live under `/api/v1` (`src/business_profile/handlers.rs`).

| Method | Route | Role | What it does |
|---|---|---|---|
| GET | `/business-profile` | `owner` only | Returns all profile fields, including bank data, `has_logo` and `updated_at` (`401`, `403`) |
| PATCH | `/business-profile` | `owner` only | Tri-state partial update: omitted keeps, explicit `null` or blank clears, non-blank trims and sets; returns the updated profile (`200`; `401`, `403`, `409` lock timeout, `422` invalid field) |
| GET | `/business-profile/logo` | Any authenticated | Returns the stored image bytes with canonical `Content-Type`, strong `ETag`, `Cache-Control: private, max-age=60` and `X-Content-Type-Options: nosniff`; `304` when `If-None-Match` matches; `204` with `nosniff` when no valid logo is stored (`401`) |
| PUT | `/business-profile/logo` | `owner` only | `multipart/form-data` with one `logo` field; validates size and magic bytes before writing; replaces the stored image (`204`; `401`, `403`, `409`, `422`) |
| DELETE | `/business-profile/logo` | `owner` only | Clears both logo columns; idempotent when no logo exists (`204`; `401`, `403`, `409`) |

`PATCH` runs under a transaction holding the singleton row lock with a bounded
`lock_timeout` of `5s`; a concurrent update that cannot acquire the row lock in
time answers `409 Conflict` and changes nothing. Validation runs before any
write, so an invalid email, control character or overlong field leaves the
stored profile unchanged. An empty patch is a safe no-op and does not bump
`updated_at`.

`PUT /business-profile/logo` streams the multipart field and stops as soon as
the running total passes the 512 KiB cap, so an oversized upload cannot buffer
arbitrarily. The header on `GET /business-profile/logo` is re-derived from the
stored bytes on every read; the stored content type is never echoed directly.

## UI

**System → Business** (`frontend/src/routes/(app)/system/+page.svelte` with
`frontend/src/lib/components/system-business-tab.svelte`) renders the profile
for owners. The form is generated from `BUSINESS_FIELDS` in
`frontend/src/lib/business-profile-fields.ts`, shared with the first-run
`/setup` form so both show the same fields, bounds and grouping:

- **Identity:** trade name, legal name, tax ID.
- **Contact:** address, phone, email.
- **Bank:** bank name, account, holder, note (owner-only data).
- **Documents:** document footer, with helper text explaining that it is added
  below the standard notice on generated PDF documents.

Only changed fields travel in the `PATCH` body; clearing a field sends `null`.
The logo preview and choose/remove buttons live above the text form and apply
immediately without the Save button: uploads are downscaled client-side, sent
to `PUT /business-profile/logo`, and the profile is refreshed so `has_logo`
stays in sync. A sidebar/app-shell listener reloads the logo after changes.
