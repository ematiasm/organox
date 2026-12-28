// Base A4 portrait layout for Organox business documents.

#import "_common.typ": *

#let payload = json(bytes(sys.inputs.payload))
#a4-document(payload, none)
