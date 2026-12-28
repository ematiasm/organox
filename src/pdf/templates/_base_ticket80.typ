// Base 80mm thermal ticket layout for Organox business documents.

#import "_common.typ": *

#let payload = json(bytes(sys.inputs.payload))
#ticket-document(payload, none)
