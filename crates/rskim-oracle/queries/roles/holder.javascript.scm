; Role oracle, `holder` role (javascript): named functions and containers.
; Grammar: tree-sitter-javascript 0.25.0.
;
; Copy of crates/rskim-core/src/decl.rs: is_declaration_kind (217–229)
; minus LEAF_KINDS (32–41), restricted to kinds in this grammar.
; Capture the whole declaration. For @holder.outside_block, apply the
; nested-variable drop (171–175) before the declaration can hold a call.
[
  (function_declaration)
  (generator_function_declaration)
  (class_declaration)
  (method_definition)
] @holder
(variable_declarator) @holder.outside_block
