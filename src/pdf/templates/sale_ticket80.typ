// Compact 80mm thermal ticket layout for a completed sale.

#import "_common.typ": *

#let ticket-items(payload, sale) = {
  let items = field(sale, "items", default: ())
  if items.len() == 0 { return [] }
  let blocks = ()
  for item in items {
    let name = clean(field(item, "name", default: none))
    let sku = clean(field(item, "sku", default: none))
    let qty = clean(field(item, "quantity_unit", default: none))
    let price = clean(field(item, "unit_price", default: none))
    let sub = clean(field(item, "subtotal", default: none))
    let detail = join-parts((
      if sku == none { none } else { label(payload, "sku", "SKU") + ": " + sku },
      if qty == none or price == none { none } else { qty + " x " + price },
    ))
    blocks.push(grid(
      columns: (1fr, auto),
      column-gutter: 2mm,
      align: (left, right),
      if name == none { [] } else { text(weight: "semibold", name) },
      if sub == none { [] } else { text(weight: "semibold", sub) },
    ))
    if detail != "" {
      blocks.push(text(size: 7pt, fill: rgb("#4b5563"), detail))
    }
  }
  stack(dir: ttb, spacing: 1.4mm, ..blocks)
}

#let ticket-summary(sale) = {
  let lines = field(sale, "summary", default: ())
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
#let sale = field(payload, "sale", default: none)
#let body = if sale == none { none } else {
  stack(
    dir: ttb,
    spacing: 2.5mm,
    ticket-items(payload, sale),
    line(length: 100%, stroke: 0.4pt + rgb("#9ca3af")),
    ticket-summary(sale),
  )
}
#ticket-document(payload, body)
