; Role oracle, `holder` role (python): named functions and containers.
; Grammar: tree-sitter-python 0.25.0.
;
; Copy of crates/rskim-core/src/decl.rs: is_declaration_kind minus LEAF_KINDS.
; Capture: @holder, the whole declaration.
[
  (function_definition)
  (class_definition)
] @holder
