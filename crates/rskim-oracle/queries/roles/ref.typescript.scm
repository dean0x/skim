; TypeScript identifier-kind candidates for ref sites.
; Grammar: tree-sitter-typescript 0.23.2 (LANGUAGE_TYPESCRIPT).
([
  (identifier)
  (private_property_identifier)
  (property_identifier)
  (shorthand_property_identifier)
  (statement_identifier)
  (type_identifier)
] @ref)
