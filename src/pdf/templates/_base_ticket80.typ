// Base 80mm thermal ticket layout for Organox business documents.

#import "_common.typ": *

#let ticket-document(payload, body) = {
  let watermark = clean(field(payload, "watermark", default: none))
  let locale = clean(field(payload, "locale", default: none))
  let lang = if locale == none { "en" } else { locale }

  set page(
    width: 80mm,
    height: auto,
    margin: (x: 4mm, y: 5mm),
    background: if watermark == none { none } else { ticket-watermark-layer(watermark) },
  )
  set text(
    font: "Libertinus Serif",
    size: 8.5pt,
    fill: rgb("#111827"),
    lang: lang,
    features: ("tnum",),
  )
  set par(leading: 0.5em)

  let letterhead = letterhead-data(payload)
  if letterhead != none {
    ticket-letterhead(letterhead, payload)
    v(2.5mm)
  }

  doc-header(payload, compact: true)

  let meta = field(payload, "meta", default: none)
  if meta != none {
    v(2.5mm)
    meta-grid(meta)
  }

  let table-data = field(payload, "table", default: none)
  if table-data != none {
    v(2.5mm)
    data-table(table-data, compact: true)
  }

  let lines = field(payload, "body", default: none)
  if lines != none {
    v(2.5mm)
    body-lines(lines, compact: true)
  }

  if body != none {
    v(2.5mm)
    body
  }

  v(4mm)
  ticket-footer(payload)
}

#let payload = json(bytes(sys.inputs.payload))
#ticket-document(payload, none)
