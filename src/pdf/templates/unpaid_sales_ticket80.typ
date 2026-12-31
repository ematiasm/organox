// Compact 80mm thermal ticket layout for a customer's unpaid sales summary.

#import "_common.typ": *

#let ticket-sale-items(payload, items) = {
  if items == none or items.len() == 0 { return [] }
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
      if name == none { [] } else { breakable(name, weight: "semibold") },
      if sub == none { [] } else { text(weight: "semibold", sub) },
    ))
    if detail != "" {
      blocks.push(breakable(detail, size: 7pt, fill: rgb("#4b5563")))
    }
  }
  stack(dir: ttb, spacing: 1.2mm, ..blocks)
}

#let ticket-sale-totals(totals) = {
  if totals == none or totals.len() == 0 { return [] }
  let cells = ()
  for row in totals {
    let row-label = clean(field(row, "label", default: none))
    let row-value = clean(field(row, "value", default: none))
    let bold = field(row, "bold", default: false)
    if row-label != none or row-value != none {
      let weight = if bold { "bold" } else { "regular" }
      let fill-color = if bold { rgb("#111827") } else { rgb("#4b5563") }
      cells.push(breakable(if row-label == none { "" } else { row-label }, size: 7.8pt, weight: weight, fill: fill-color))
      cells.push(text(size: 7.8pt, weight: weight, fill: rgb("#111827"), if row-value == none { "" } else { row-value }))
    }
  }
  if cells.len() == 0 { return [] }
  grid(
    columns: (1fr, auto),
    column-gutter: 2mm,
    row-gutter: 0.8mm,
    align: (left, right),
    ..cells,
  )
}

#let ticket-sale-debit-notes(title, entries) = {
  if entries == none or entries.len() == 0 { return [] }
  let section-title = clean(title)
  let blocks = ()
  if section-title != none {
    blocks.push(breakable(section-title, size: 7.8pt, weight: "bold"))
  }
  for entry in entries {
    let entry-title = clean(field(entry, "title", default: none))
    let detail = clean(field(entry, "detail", default: none))
    let items = field(entry, "items", default: ())
    let lines = ()
    if entry-title != none {
      lines.push(breakable(entry-title, size: 7.4pt, weight: "semibold"))
    }
    if detail != none {
      lines.push(breakable(detail, size: 6.9pt, fill: rgb("#4b5563")))
    }
    for item in items {
      let value = clean(item)
      if value != none {
        lines.push(par(leading: 0.4em, breakable(value, size: 6.9pt)))
      }
    }
    if lines.len() > 0 {
      blocks.push(stack(dir: ttb, spacing: 0.4mm, ..lines))
    }
  }
  if blocks.len() == 0 { return [] }
  stack(dir: ttb, spacing: 1mm, ..blocks)
}

#let ticket-sale-block(payload, sale) = {
  let heading = clean(field(sale, "heading", default: none))
  let date = clean(field(sale, "date", default: none))
  let due-line = clean(field(sale, "due_date_line", default: none))
  let items = field(sale, "items", default: ())
  let totals = field(sale, "totals", default: ())

  let blocks = ()
  if heading != none or date != none {
    blocks.push(grid(
      columns: (1fr, auto),
      column-gutter: 2mm,
      align: (left, right),
      if heading == none { [] } else { breakable(heading, size: 8.5pt, weight: "bold") },
      if date == none { [] } else { text(size: 7.2pt, fill: rgb("#4b5563"), date) },
    ))
  }
  if due-line != none {
    blocks.push(breakable(due-line, size: 7pt, fill: rgb("#4b5563")))
  }
  let rendered-items = ticket-sale-items(payload, items)
  if rendered-items != [] {
    blocks.push(rendered-items)
  }
  let debit-notes-title = field(sale, "debit_notes_title", default: none)
  let debit-notes = field(sale, "debit_notes", default: ())
  if debit-notes != none and debit-notes.len() > 0 {
    let rendered-debit-notes = ticket-sale-debit-notes(debit-notes-title, debit-notes)
    if rendered-debit-notes != [] {
      blocks.push(rendered-debit-notes)
    }
  }
  let rendered-totals = ticket-sale-totals(totals)
  if rendered-totals != [] {
    blocks.push(rendered-totals)
  }
  stack(dir: ttb, spacing: 1.5mm, ..blocks)
}

#let payload = json(bytes(sys.inputs.payload))
#let summary = field(payload, "unpaid_sales", default: none)
#let body = if summary == none { none } else {
  let sales = field(summary, "sales", default: ())
  let empty-msg = clean(field(summary, "empty_message", default: none))
  let grand-label = clean(field(summary, "grand_total_label", default: none))
  let grand-value = clean(field(summary, "grand_total", default: none))
  let blocks = ()
  if sales.len() == 0 {
    if empty-msg != none {
      blocks.push(breakable(empty-msg, size: 8pt, fill: rgb("#4b5563")))
    }
  } else {
    for (idx, sale) in sales.enumerate() {
      if idx > 0 {
        blocks.push(line(length: 100%, stroke: 0.4pt + rgb("#9ca3af")))
      }
      blocks.push(ticket-sale-block(payload, sale))
    }
  }
  if grand-label != none and grand-value != none {
    blocks.push(line(length: 100%, stroke: 0.7pt + rgb("#111827")))
    blocks.push(grid(
      columns: (1fr, auto),
      column-gutter: 2mm,
      align: (left, right),
      breakable(grand-label, size: 9.5pt, weight: "bold"),
      text(size: 9.5pt, weight: "bold", grand-value),
    ))
  }
  if blocks.len() == 0 { none } else { stack(dir: ttb, spacing: 2.2mm, ..blocks) }
}
#ticket-document(payload, body)
