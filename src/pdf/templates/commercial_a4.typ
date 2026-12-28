// Shared A4 layout for commercial documents (purchases, purchase orders,
// credit notes, and purchase returns).

#import "_common.typ": *

#let payload = json(bytes(sys.inputs.payload))
#a4-document(payload, none)
