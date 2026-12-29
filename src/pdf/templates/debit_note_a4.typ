// A4 layout for a price-update debit note.

#import "_common.typ": *

#let payload = json(bytes(sys.inputs.payload))
#a4-document(payload, none)
