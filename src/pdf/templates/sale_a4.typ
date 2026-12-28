// A4 layout for a completed sale.

#import "_common.typ": *

#let payload = json(bytes(sys.inputs.payload))
#a4-document(payload, none)
