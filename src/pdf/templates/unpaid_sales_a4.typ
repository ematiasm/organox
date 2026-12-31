// A4 unpaid sales summary document with product line-item detail per sale.

#import "_common.typ": *

#let sale-totals(totals) = {
  if totals == none or totals.len() == 0 { return [] }
  let cells = ()
  for row in totals {
    let row-label = clean(field(row, "label", default: none))
    let row-value = clean(field(row, "value", default: none))
    let bold = field(row, "bold", default: false)
    if row-label != none or row-value != none {
      let weight = if bold { "bold" } else { "regular" }
      let fill-color = if bold { rgb("#111827") } else { rgb("#4b5563") }
      cells.push(breakable(if row-label == none { "" } else { row-label }, size: 8.8pt, weight: weight, fill: fill-color))
      cells.push(breakable(if row-value == none { "" } else { row-value }, size: 8.8pt, weight: weight, fill: rgb("#111827")))
    }
  }
  if cells.len() == 0 { return [] }
  align(
    right,
    grid(
      columns: (auto, auto),
      column-gutter: 5mm,
      row-gutter: 1mm,
      align: (right, right),
      ..cells,
    ),
  )
}

#let sale-debit-notes(title, entries) = {
  if entries == none or entries.len() == 0 { return [] }
  let section-title = clean(title)
  let blocks = ()
  if section-title != none {
    blocks.push(breakable(section-title, size: 9.2pt, weight: "bold"))
  }
  for entry in entries {
    let entry-title = clean(field(entry, "title", default: none))
    let detail = clean(field(entry, "detail", default: none))
    let items = field(entry, "items", default: ())
    let lines = ()
    if entry-title != none {
      lines.push(breakable(entry-title, size: 8.8pt, weight: "semibold"))
    }
    if detail != none {
      lines.push(breakable(detail, size: 8.2pt, fill: rgb("#4b5563")))
    }
    for item in items {
      let value = clean(item)
      if value != none {
        lines.push(par(leading: 0.5em, breakable(value, size: 8.2pt)))
      }
    }
    if lines.len() > 0 {
      blocks.push(stack(dir: ttb, spacing: 0.6mm, ..lines))
    }
  }
  if blocks.len() == 0 { return [] }
  stack(dir: ttb, spacing: 1.4mm, ..blocks)
}

#let sale-section(sale) = {
  let heading = clean(field(sale, "heading", default: none))
  let date = clean(field(sale, "date", default: none))
  let due-line = clean(field(sale, "due_date_line", default: none))
  let table-data = field(sale, "table", default: none)
  let totals = field(sale, "totals", default: ())
  let meta-right = join-parts((date, due-line))

  let header = block(
    width: 100%,
    sticky: true,
    fill: rgb("#f3f4f6"),
    inset: (x: 2.5mm, y: 1.8mm),
    radius: 1.2mm,
    grid(
      columns: (auto, 1fr),
      column-gutter: 4mm,
      align: (left + horizon, right + horizon),
      if heading == none { [] } else { breakable(heading, size: 10pt, weight: "bold") },
      if meta-right == "" { [] } else { breakable(meta-right, size: 8.5pt, fill: rgb("#4b5563")) },
    ),
  )

  let blocks = (header,)
  if table-data != none {
    blocks.push(data-table(table-data))
  }
  let debit-notes-title = field(sale, "debit_notes_title", default: none)
  let debit-notes = field(sale, "debit_notes", default: ())
  if debit-notes != none and debit-notes.len() > 0 {
    let rendered-debit-notes = sale-debit-notes(debit-notes-title, debit-notes)
    if rendered-debit-notes != [] {
      blocks.push(rendered-debit-notes)
    }
  }
  let rendered-totals = sale-totals(totals)
  if rendered-totals != [] {
    blocks.push(rendered-totals)
  }
  stack(dir: ttb, spacing: 2.2mm, ..blocks)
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
      blocks.push(breakable(empty-msg, size: 9.5pt, fill: rgb("#4b5563")))
    }
  } else {
    for sale in sales {
      blocks.push(sale-section(sale))
    }
  }
  if grand-label != none and grand-value != none {
    blocks.push(block(
      width: 100%,
      breakable: false,
      [
        #line(length: 100%, stroke: 0.8pt + rgb("#111827"))
        #v(2mm)
        #grid(
          columns: (1fr, auto),
          column-gutter: 4mm,
          align: (left + horizon, right + horizon),
          breakable(grand-label, size: 11pt, weight: "bold"),
          text(size: 11pt, weight: "bold", grand-value),
        )
      ],
    ))
  }
  if blocks.len() == 0 { none } else { stack(dir: ttb, spacing: 5mm, ..blocks) }
}
#a4-document(payload, body)
