// Compact 80mm thermal ticket layout for a price-update debit note.

#import "_common.typ": *

#let ticket-items(payload, debit_note) = {
  let items = field(debit_note, "items", default: ())
  if items.len() == 0 { return [] }
  let blocks = ()
  for item in items {
    let name = clean(field(item, "name", default: none))
    let sku = clean(field(item, "sku", default: none))
    let qty = clean(field(item, "quantity_unit", default: none))
    let prev = clean(field(item, "previous_unit_price", default: none))
    let new = clean(field(item, "new_unit_price", default: none))
    let delta = clean(field(item, "delta_amount", default: none))
    blocks.push(grid(
      columns: (1fr, auto),
      column-gutter: 2mm,
      align: (left, right),
      if name == none { [] } else { text(weight: "semibold", name) },
      if delta == none { [] } else { text(weight: "semibold", delta) },
    ))
    let sku-part = if sku == none { none } else { label(payload, "sku", "SKU") + ": " + sku }
    let price-change = if prev == none or new == none { none } else { prev + " → " + new }
    let detail = join-parts((sku-part, qty, price-change))
    if detail != "" {
      blocks.push(text(size: 7pt, fill: rgb("#4b5563"), detail))
    }
  }
  stack(dir: ttb, spacing: 1.4mm, ..blocks)
}

#let ticket-summary(debit_note) = {
  let lines = field(debit_note, "summary", default: ())
  if lines.len() == 0 { return [] }
  let blocks = ()
  for line in lines {
    let value = clean(line)
    if value != none {
      blocks.push(par(leading: 0.45em, value))
    }
  }
  stack(dir: ttb, spacing: 1.5mm, ..blocks)
}

#let payload = json(bytes(sys.inputs.payload))
#let debit-note = field(payload, "debit_note", default: none)
#let body = if debit-note == none { none } else {
  stack(
    dir: ttb,
    spacing: 2.5mm,
    ticket-items(payload, debit-note),
    line(length: 100%, stroke: 0.4pt + rgb("#9ca3af")),
    ticket-summary(debit-note),
  )
}
#ticket-document(payload, body)
