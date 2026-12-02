; Role oracle, `holder` role (typescript): named functions and containers.
; Grammar: tree-sitter-typescript 0.23.2 (LANGUAGE_TYPESCRIPT).
;
; Copy of crates/rskim-core/src/decl.rs: is_declaration_kind (217–229)
; minus LEAF_KINDS (32–41).
; Capture the whole declaration. For @holder.outside_block, apply the
; nested-variable drop (171–175) before the declaration can hold a call.
[
  (function_declaration)
  (generator_function_declaration)
  (function_signature)
  (class_declaration)
  (abstract_class_declaration)
  (interface_declaration)
  (enum_declaration)
  (method_definition)
] @holder
(variable_declarator) @holder.outside_block
