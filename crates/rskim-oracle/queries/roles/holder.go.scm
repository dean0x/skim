; Role oracle, `holder` role (go): named functions and containers.
; Grammar: tree-sitter-go 0.25.0.
;
; Copy of crates/rskim-core/src/decl.rs: is_declaration_kind minus LEAF_KINDS.
; A type_spec holds its type expression. A const_spec or var_spec is a leaf.
; Capture: @holder, the whole declaration.
[
  (function_declaration)
  (method_declaration)
  (type_spec)
] @holder
