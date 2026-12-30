// Shared layout primitives for Organox PDF documents.

#let field(value, key, default: none) = {
  if value == none {
    default
  } else if type(value) == dictionary {
    if key in value { value.at(key) } else { default }
  } else {
    default
  }
}

// Unbroken tokens longer than this many clusters are laid out with explicit
// line breaks measured against the available width, so long references, SKUs
// and names wrap inside their cell instead of running past the page margin.
#let max-unbroken-clusters = 24

// Collapse every whitespace run (spaces, tabs, newlines) to one space. Typst
// drops tabs silently and does not break unbroken words on its own.
#let normalize-text(value) = {
  let parts = value.split()
  if parts.len() == 0 { "" } else { parts.join(" ") }
}

// Greedy line wrapping at the current text styles. It returns whole lines
// joined by explicit line breaks; no invisible characters enter the text.
#let wrap-lines(value, max-width) = {
  let lines = ()
  let current = ""
  for word in value.split(" ") {
    if word == "" { continue }
    let candidate = if current == "" { word } else { current + " " + word }
    if measure(text(candidate)).width <= max-width {
      current = candidate
      continue
    }
    if measure(text(word)).width <= max-width {
      if current != "" {
        lines.push(current)
        current = ""
      }
      current = word
      continue
    }
    let prefix = if current == "" { "" } else { current + " " }
    let line = prefix
    for cluster in word.clusters() {
      let next-line = line + cluster
      if measure(text(next-line)).width <= max-width {
        line = next-line
      } else {
        if line == prefix and prefix != "" {
          lines.push(current)
        } else if line != "" {
          lines.push(line)
        }
        line = cluster
      }
    }
    current = line
  }
  if current != "" { lines.push(current) }
  lines
}

// Render a string with styled text, wrapping only when a token may overflow.
#let breakable(value, ..args) = {
  let raw = if value == none { "" } else { str(value) }
  let needs-layout = raw.split(" ").any(word => word.clusters().len() > max-unbroken-clusters)
  if not needs-layout { return text(..args, raw) }
  box(width: 100%, text(..args, layout(available => {
    let lines = wrap-lines(raw, available.width)
    if lines.len() <= 1 { return lines.at(0, default: "") }
    let result = text(lines.at(0))
    for line in lines.slice(1) {
      result = result + linebreak() + text(line)
    }
    result
  })))
}

#let clean(value) = {
  if value == none {
    none
  } else if type(value) == str {
    let normalized = normalize-text(value)
    if normalized == "" { none } else { normalized }
  } else {
    none
  }
}

#let label(payload, key, fallback) = {
  let labels = field(payload, "labels", default: none)
  let value = clean(field(labels, key, default: none))
  if value == none { fallback } else { value }
}

#let standard-notice(payload) = {
  let notice = clean(field(payload, "standard_notice", default: none))
  if notice == none { "Internal document — Not a tax invoice" } else { notice }
}

#let document-footer(payload) = {
  let direct = clean(field(payload, "document_footer", default: none))
  if direct != none {
    direct
  } else {
    let lh = field(payload, "letterhead", default: none)
    clean(field(lh, "document_footer", default: none))
  }
}

#let letterhead-data(payload) = {
  let lh = field(payload, "letterhead", default: none)
  let logo = clean(field(payload, "logo_path", default: none))
  let trade = clean(field(lh, "trade_name", default: none))
  let legal = clean(field(lh, "legal_name", default: none))
  let tax = clean(field(lh, "tax_id", default: none))
  let address = clean(field(lh, "address", default: none))
  let phone = clean(field(lh, "phone", default: none))
  let email = clean(field(lh, "email", default: none))
  if logo == none and trade == none and legal == none and tax == none and address == none and phone == none and email == none {
    none
  } else {
    (
      logo: logo,
      trade: trade,
      legal: legal,
      tax: tax,
      address: address,
      phone: phone,
      email: email,
    )
  }
}

#let join-parts(parts, sep: " · ") = {
  let kept = ()
  for part in parts {
    if part != none { kept.push(part) }
  }
  kept.join(sep, default: "")
}

#let identity-lines(data, payload, scale: 1) = {
  let lines = ()
  if data.trade != none {
    lines.push(breakable(data.trade, size: 16pt * scale, weight: "bold"))
  }
  if data.legal != none and data.legal != data.trade {
    lines.push(breakable(data.legal, size: 9.5pt * scale, fill: rgb("#4b5563")))
  }
  let tax-label = label(payload, "tax_id", "Tax ID")
  let tax-text = if data.tax != none { tax-label + ": " + data.tax } else { none }
  let contact = join-parts((data.address, data.phone, data.email))
  let detail = join-parts((tax-text, contact))
  if detail != "" {
    lines.push(breakable(detail, size: 9pt * scale, fill: rgb("#374151")))
  }
  stack(dir: ttb, spacing: 1mm * scale, ..lines)
}

#let a4-letterhead(data, payload) = {
  let identity = identity-lines(data, payload)
  if data.logo == none {
    block(width: 100%, identity)
  } else {
    grid(
      columns: (32mm, 1fr),
      column-gutter: 6mm,
      align: (left + top, left + top),
      box(
        width: 32mm,
        height: 22mm,
        align(left + top, image(data.logo, width: 32mm, height: 22mm, fit: "contain")),
      ),
      identity,
    )
  }
  v(3.5mm)
  line(length: 100%, stroke: 1pt + rgb("#111827"))
}

#let ticket-letterhead(data, payload) = {
  if data.logo != none {
    align(center, image(data.logo, width: 68mm, height: 15mm, fit: "contain"))
    v(1.5mm)
  }
  align(center, identity-lines(data, payload, scale: 0.85))
  v(2mm)
  line(length: 100%, stroke: 0.7pt + rgb("#111827"))
}

#let doc-header(payload, compact: false) = {
  let title = clean(field(payload, "title", default: none))
  let docnum = clean(field(payload, "doc_number", default: none))
  let status = clean(field(payload, "status", default: none))
  if title == none and docnum == none and status == none {
    return []
  }
  if compact {
    align(center, [
      #if title != none { breakable(title, size: 12pt, weight: "bold") }
      #if status != none {
        if title != none { h(2mm) }
        breakable("[" + status + "]", size: 8pt, fill: rgb("#4b5563"))
      }
      #if docnum != none {
        linebreak()
        breakable(docnum, size: 10pt, weight: "semibold")
      }
    ])
  } else {
    grid(
      columns: (1fr, auto),
      column-gutter: 6mm,
      align: (left + bottom, right + bottom),
      [
        #if title != none { breakable(title, size: 18pt, weight: "bold") }
        #if status != none {
          if title != none { h(3mm) }
          box(
            inset: (x: 2.5mm, y: 1mm),
            radius: 1mm,
            stroke: 0.6pt + rgb("#6b7280"),
            breakable(status, size: 8.5pt, fill: rgb("#374151")),
          )
        }
      ],
      if docnum != none {
        box(
          inset: (x: 3mm, y: 1.2mm),
          radius: 1mm,
          fill: rgb("#111827"),
          breakable(docnum, size: 11pt, weight: "bold", fill: white),
        )
      } else { [] },
    )
  }
}

#let meta-grid(rows) = {
  if rows == none { return [] }
  let cells = ()
  for row in rows {
    let l = clean(field(row, "label", default: none))
    let v = clean(field(row, "value", default: none))
    if l != none or v != none {
      cells.push(breakable(if l == none { "" } else { l }, size: 8.5pt, fill: rgb("#4b5563")))
      cells.push(breakable(if v == none { "" } else { v }, size: 9.5pt))
    }
  }
  if cells.len() == 0 { return [] }
  grid(columns: (auto, 1fr), column-gutter: 5mm, row-gutter: 1.4mm, ..cells)
}

#let data-table(table-data, compact: false) = {
  if table-data == none { return [] }
  let columns = field(table-data, "columns", default: ())
  let rows = field(table-data, "rows", default: ())
  if columns.len() == 0 { return [] }
  let aligns = ()
  let widths = ()
  let header = ()
  for col in columns {
    let a = clean(field(col, "align", default: none))
    if a == "right" {
      aligns.push(right)
      widths.push(auto)
    } else if a == "center" {
      aligns.push(center)
      widths.push(auto)
    } else {
      aligns.push(left)
      widths.push(1fr)
    }
    let col-label = clean(field(col, "label", default: none))
    header.push(breakable(if col-label == none { "" } else { col-label }, size: if compact { 7pt } else { 8pt }, weight: "bold"))
  }
  let cells = ()
  for row in rows {
    for cell in row {
      let value = if cell == none { "" } else { normalize-text(str(cell)) }
      cells.push(breakable(value, size: if compact { 7.5pt } else { 9pt }))
    }
  }
  table(
    columns: widths,
    align: aligns,
    inset: if compact { (x: 0.8mm, y: 1mm) } else { (x: 1.6mm, y: 1.6mm) },
    stroke: (x, y) => (bottom: 0.4pt + rgb("#d1d5db")),
    table.header(..header),
    ..cells,
  )
}

#let body-lines(lines, compact: false) = {
  if lines == none { return [] }
  let blocks = ()
  for line in lines {
    let value = clean(line)
    if value != none {
      blocks.push(breakable(value))
    }
  }
  if blocks.len() == 0 { return [] }
  stack(dir: ttb, spacing: if compact { 1.5mm } else { 2.5mm }, ..blocks)
}

#let a4-watermark-layer(word) = {
  place(
    center + horizon,
    rotate(-35deg, text(size: 82pt, weight: "bold", fill: rgb("#11182722"), tracking: 5pt, word)),
  )
}

#let ticket-watermark-layer(word) = {
  place(
    center + horizon,
    rotate(-35deg, text(size: 30pt, weight: "bold", fill: rgb("#11182722"), tracking: 2pt, word)),
  )
}

#let a4-signature-block(entries) = {
  let cells = ()
  let columns = ()
  for entry in entries {
    let signature-label = clean(field(entry, "label", default: none))
    let name = clean(field(entry, "name", default: none))
    columns.push(1fr)
    cells.push(block(width: 100%, breakable: false, [
      #line(length: 100%, stroke: 0.6pt + rgb("#111827"))
      #v(1.5mm)
      #if signature-label != none {
        breakable(signature-label, size: 9pt, weight: "semibold")
      }
      #if name != none {
        linebreak()
        breakable(name, size: 8.5pt, fill: rgb("#4b5563"))
      }
    ]))
  }
  if cells.len() == 0 { return [] }
  grid(
    columns: columns,
    column-gutter: 12mm,
    align: left + top,
    ..cells,
  )
}

#let a4-footer(payload) = {
  let notice = standard-notice(payload)
  let custom = document-footer(payload)
  let emitted = clean(field(payload, "emitted_at", default: none))
  let issued-label = label(payload, "issued", "Issued")
  let page-label = label(payload, "page", "Page")
  set text(size: 8pt, fill: rgb("#4b5563"))
  set par(leading: 0.45em)
  line(length: 100%, stroke: 0.5pt + rgb("#9ca3af"))
  v(1.5mm)
  block(width: 100%, [
    #breakable(notice, weight: "semibold")
    #if custom != none {
      linebreak()
      breakable(custom)
    }
  ])
  v(1mm)
  grid(
    columns: (1fr, auto),
    column-gutter: 4mm,
    align: (left, right),
    if emitted != none { breakable(issued-label + ": " + emitted) } else { [] },
    context text(
      page-label + " " + str(counter(page).get().first()) + " / " + str(counter(page).final().first()),
    ),
  )
}

#let ticket-footer(payload) = {
  let notice = standard-notice(payload)
  let custom = document-footer(payload)
  let emitted = clean(field(payload, "emitted_at", default: none))
  let issued-label = label(payload, "issued", "Issued")
  set text(size: 7pt, fill: rgb("#374151"))
  set par(leading: 0.45em)
  line(length: 100%, stroke: 0.5pt + rgb("#6b7280"))
  v(1.5mm)
  align(center, [
    #breakable(notice)
    #if custom != none {
      linebreak()
      breakable(custom)
    }
    #if emitted != none {
      linebreak()
      breakable(issued-label + ": " + emitted)
    }
  ])
}


#let price-update-entry(entry, compact: false) = {
  let title = clean(field(entry, "title", default: none))
  let detail = clean(field(entry, "detail", default: none))
  let items = field(entry, "items", default: ())
  let lines = ()
  if title != none {
    lines.push(breakable(title, size: if compact { 8pt } else { 9.5pt }, weight: "semibold"))
  }
  if detail != none {
    lines.push(breakable(detail, size: if compact { 7pt } else { 8.5pt }, fill: rgb("#4b5563")))
  }
  for item in items {
    let value = clean(item)
    if value != none {
      lines.push(par(
        leading: if compact { 0.4em } else { 0.5em },
        breakable(value, size: if compact { 7.2pt } else { 8.8pt }),
      ))
    }
  }
  if lines.len() == 0 { return none }
  stack(dir: ttb, spacing: if compact { 0.5mm } else { 0.8mm }, ..lines)
}

#let price-updates-section(data, compact: false) = {
  let title = clean(field(data, "title", default: none))
  let entries = field(data, "entries", default: ())
  let blocks = ()
  if title != none {
    blocks.push(breakable(title, size: if compact { 9pt } else { 11pt }, weight: "bold"))
  }
  for entry in entries {
    let rendered = price-update-entry(entry, compact: compact)
    if rendered != none {
      blocks.push(rendered)
    }
  }
  if blocks.len() == 0 { return none }
  stack(dir: ttb, spacing: if compact { 1.4mm } else { 2.6mm }, ..blocks)
}

#let price-updates-block(payload, compact: false) = {
  let data = field(payload, "price_updates", default: none)
  if data == none { return none }
  let entries = field(data, "entries", default: ())
  if entries.len() == 0 { return none }
  let section = price-updates-section(data, compact: compact)
  if section == none { return none }
  stack(
    dir: ttb,
    spacing: if compact { 1.6mm } else { 2.4mm },
    line(length: 100%, stroke: (if compact { 0.4pt } else { 0.5pt }) + rgb("#9ca3af")),
    section,
  )
}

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

  let price-updates = price-updates-block(payload, compact: false)
  if price-updates != none {
    v(4mm)
    price-updates
  }

  if body != none {
    v(4mm)
    body
  }

  let signatures = field(payload, "signatures", default: none)
  if type(signatures) == array and signatures.len() > 0 {
    block(width: 100%, breakable: false, [
      #v(10mm)
      #a4-signature-block(signatures)
    ])
  }
}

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

  let price-updates = price-updates-block(payload, compact: true)
  if price-updates != none {
    v(2.5mm)
    price-updates
  }

  if body != none {
    v(2.5mm)
    body
  }

  v(4mm)
  ticket-footer(payload)
}
