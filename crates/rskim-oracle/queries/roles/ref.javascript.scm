; JavaScript identifier-kind candidates for ref sites.
; Grammar: tree-sitter-javascript 0.25.0.
([
  (identifier)
  (private_property_identifier)
  (property_identifier)
  (shorthand_property_identifier)
  (statement_identifier)
] @ref)
