; Role oracle, `holder` role (rust): named functions and containers.
; Grammar: tree-sitter-rust 0.24.0.
;
; Copy of crates/rskim-core/src/decl.rs: is_declaration_kind minus LEAF_KINDS.
; An impl_item is not a declaration. Its methods may hold calls.
; Capture: @holder, the whole declaration.
[
  (function_item)
  (function_signature_item)
  (struct_item)
  (enum_item)
  (union_item)
  (trait_item)
  (mod_item)
  (macro_definition)
] @holder
