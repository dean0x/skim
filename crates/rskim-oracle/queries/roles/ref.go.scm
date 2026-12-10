; Go identifier-kind candidates for ref sites.
; Grammar: tree-sitter-go 0.25.0.
([
  (blank_identifier)
  (field_identifier)
  (identifier)
  (package_identifier)
  (type_identifier)
] @ref)
