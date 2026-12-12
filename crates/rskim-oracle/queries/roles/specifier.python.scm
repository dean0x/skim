; Static Python module specifiers. Aliases do not change the module name.
; Grammar: tree-sitter-python 0.25.0.
(import_statement name: (dotted_name) @spec)
(import_statement name: (aliased_import name: (dotted_name) @spec))
(import_from_statement module_name: [(dotted_name) (relative_import)] @spec)
(import_from_statement name: (dotted_name) @spec)
(import_from_statement name: (aliased_import name: (dotted_name) @spec))
(import_from_statement (wildcard_import) @spec)
