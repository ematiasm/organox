# Movement document link

Objective: let an operator click a stock movement and open the document that caused it.

## Specs

- **S1** — The user asks, verbatim: "Necesito poder hacer click en el movimiento de stock y que me abra el documento el cual origino el movimiento." A stock movement that carries a document source opens that originating document (sale, purchase, credit note, or purchase return) when clicked. Manual movements (`adjustment`, `loss`) have no originating document and stay non-clickable.

## Tasks

- [ ] T1 | S1 | inline | commit `pending`: expose the movement's source document in the catalog movements API.
- [ ] T2 | S1 | inline | commit `pending`: make movements clickable and open the originating document (product drawer, movements screen, document deep links, i18n).
- [ ] T3 | S1 | inline | commit `pending`: update docs and run the full check.

## Log

- **L1** (user, verbatim): "Necesito poder hacer click en el movimiento de stock y que me abra el documento el cual origino el movimiento."
