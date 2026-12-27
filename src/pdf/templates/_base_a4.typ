// Base A4 portrait layout for Organox business documents.

#import "_common.typ": *

#let a4-document(payload, body) = {
  let watermark = clean(field(payload, "watermark", default: none))
  let locale = clean(field(payload, "locale", default: none))
  let lang = if locale == none { "en" } else { locale }

  set page(
    paper: "a4",
    margin: (top: 16mm, bottom: 38mm, x: 16mm),
    footer: a4-footer(payload),
    footer-descent: 5mm,
    background: if watermark == none { none } else { a4-watermark-layer(watermark) },
  )
  set text(
    font: "Libertinus Serif",
    size: 10pt,
    fill: rgb("#111827"),
    lang: lang,
    features: ("tnum",),
  )
  set par(leading: 0.6em)

  let letterhead = letterhead-data(payload)
  if letterhead != none {
    a4-letterhead(letterhead, payload)
    v(4mm)
  }

  doc-header(payload)

  let meta = field(payload, "meta", default: none)
  if meta != none {
    v(4mm)
    meta-grid(meta)
  }

  let table-data = field(payload, "table", default: none)
  if table-data != none {
    v(4mm)
    data-table(table-data)
  }

  let lines = field(payload, "body", default: none)
  if lines != none {
    v(4mm)
    body-lines(lines)
  }

  if body != none {
    v(4mm)
    body
  }
}

#let payload = json(bytes(sys.inputs.payload))
#a4-document(payload, none)
