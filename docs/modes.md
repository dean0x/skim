# Transformation Modes

Skim offers six transformation modes, each with different levels of aggressiveness and use cases. Choose the mode based on how much information you need to preserve.

## Mode Comparison

| Mode       | Token Reduction | What's Kept                              | What's Removed              |
|------------|-----------------|------------------------------------------|-----------------------------|
| Full       | 0%              | Everything (original source)             | Nothing                     |
| Minimal    | 15-30% †        | All code, doc comments, module header comments (every language) | Non-doc comments — module header comments are preserved in **every** language (#476) |
| Pseudo     | 30-50% †        | Logic flow, names, values, visibility, return types, TypeScript/Rust parameter types, TypeScript type-member annotations, Rust lifetimes/generics/where-clauses/attributes | Parameter type annotations (Python only), TypeScript class-field annotations, generics in Java/Kotlin/Swift/C# (Rust and TypeScript preserve them; Go strips none of these), decorators, statement semicolons (type-member, declaration-terminating and array-length `;` are preserved — see Pseudo Mode) |
| Structure  | 60-80% ‡        | Signatures, types, classes, imports      | Function bodies             |
| Signatures | 85-92%          | Only callable signatures                 | Everything else             |
| Types      | 90-95%          | Only type definitions                    | All code                    |

† **Unverified targets, not measured figures.** Neither number was derived from a measurement, and no CI gate defends them — ADR-008's archaeology traces pseudo's "30-50%" to the original pseudo-mode commit (04b5f9f, #70), copied into six files and never re-derived, and ADR-007's own text says "no CI gate defends pseudo's 30-50% reduction target". Both modes have since been widened to preserve *more* content — module header comments are now kept in every language (#476), and Rust's pseudo mode strips only statement semicolons (declaration terminators and the array-length `;` are preserved) and non-doc comments — so treat these two rows as aspirational until they are re-measured. Minimal mode has a known counter-example: a file whose only comments are its module header now reduces by 0%, `tests/fixtures/sql/simple.sql` being exactly that file.

‡ **Measured basis: 60.3%.** Structure mode is measured at 60.3% on a production TypeScript codebase (README's reduction tables). The range on the row above is stated wide enough to contain it. No CI gate defends the range either way: the only reduction ratio any test asserts is `> 0.30`, on the JSON and YAML structure-mode fixtures.

## Structure Mode (Default)

### Overview

**Token reduction: 60-80%** — the only measured figure is 60.3%, on the production TypeScript codebase in README's reduction tables, and the range is stated wide enough to contain it. No CI gate defends the range: the only reduction ratio any test asserts is `> 0.30`, on the JSON and YAML structure-mode fixtures.

Default reads start with structure. An explicit `--mode structure` keeps that mode without the default character bound.

With no `--mode`, `--max-lines`, `--last-lines`, `--tokens` or `--symbol`, `skim FILE` and `skim -` have a default bound.
Stdout plus its view notice stays strictly below **29,000 characters** (Unicode scalar values, not bytes).
The count includes source line numbers and the elision marker.
The bound applies to every output destination: terminals, pipes and file redirects.
Skim tries **structure → signatures → types** and serves the first non-empty view that fits, with one choice. When signatures fits, skim also tries types, and serves types when types fits and keeps more declarations (type definitions against signatures). A tie keeps signatures.
JSON, YAML and TOML keep their structure view instead of this step-down.

If no view fits, skim cuts the last non-empty view on whole lines.
Over-limit raw text also gets whole-line cuts.
The last stdout line counts hidden source lines with a complete source map, or hidden view lines without one.
One stderr notice names the served mode, the limit and any cut. Skim writes it before the view.
A warm cache read keeps the cold read's output and notice.

Use `--symbol NAME` for one declaration in a file.
Use `--max-lines N` for a line limit on files or stdin.
Use a typed `--mode` to keep that mode, or `SKIM_PASSTHROUGH=1` for raw file or stdin output.
Limits in other agents are not known.
Optional `--show-stats` and `SKIM_DEBUG` lines are outside the count.

A default directory, glob or file list uses the same limit for the whole run, even if it resolves to one file.
Headers, line numbers, markers and the view notice count. Other stderr lines do not count.
Skim tries structure, signatures and types for the run before it cuts whole lines or omits trailing files.
Cut markers count hidden view lines. The last stdout line counts omitted files.

Typed modes, `--max-lines`, `--last-lines`, `--tokens` and `--symbol` do not use the default character limit.
`--max-lines` and `--last-lines` apply per file. Hook file rewrites select a mode or a line limit.

### What's Preserved

- Function and method signatures
- Class declarations
- Interface definitions
- Type aliases and enums
- Import/export statements
- Comments (structural comments like JSDoc)

### What's Removed

- Function bodies (replaced with `/* ... */`)
- Implementation logic
- Variable assignments
- Loop contents
- Conditional branches

### Usage

```bash
skim file.ts --mode structure

# Start with structure; apply the default character bound
skim file.ts
```

### Example

**Input (TypeScript):**
```typescript
export class UserService {
    async findUser(id: string): Promise<User> {
        const user = await db.users.findOne({ id });
        if (!user) throw new NotFoundError();
        return user;
    }
}
```

**Output:**
```typescript
export class UserService {
    async findUser(id: string): Promise<User> { /* ... */ }
}
```

### Use Cases

- **Understanding code organization** - See how the codebase is structured
- **API exploration** - Understand what functions/classes are available
- **LLM context optimization** - Give AI enough context to understand architecture
- **Code review** - Focus on interface changes without implementation noise

### Best For

- Initial codebase exploration
- Architectural discussions
- Broad understanding of multiple files

## Signatures Mode

### Overview

**Token reduction: 85-92%**

Signatures mode is more aggressive - it keeps ONLY callable signatures and removes everything else, including type definitions and imports.

### What's Preserved

- Function declarations (name, parameters, return type)
- Method signatures
- Function names and their types
- TypeScript and JavaScript arrow functions and function expressions. The view shows the name from `const`, `let`, `var`, a class field, an object key, an assignment or `export default`. It omits the body.
- The `export` prefix on TypeScript and JavaScript declarations that the view shows, for example `export const top = (a: number): number =>`. See [How to read `export`](#how-to-read-export) for the limits.

A wrapped value such as `const Card = memo((p: Props) =>` prints if all three rules hold:

- The function is the first argument of each call.
- Each callee is a name or a dotted name (`memo`, `React.memo`).
- The outer call is the value of a top-level declaration or of `export default`.

Skim reads syntax, not types. A top-level `const ys = xs.map((x) =>` also prints. A function value with no name prints nothing. Examples include a callback in a function body, an IIFE or a returned function.

### What's Removed

- Function bodies
- Type definitions
- Interface declarations
- Imports and re-exports (`export { a }`, `export * from`)
- Class member variables
- Everything except callable functions

### Usage

```bash
skim file.ts --mode signatures
```

### Example

**Input (TypeScript):**
```typescript
interface User {
    id: string;
    name: string;
}

export class UserService {
    private db: Database;

    async findUser(id: string): Promise<User> {
        const user = await db.users.findOne({ id });
        if (!user) throw new NotFoundError();
        return user;
    }
}
```

**Output:**
```typescript
async findUser(id: string): Promise<User>
```

### Use Cases

- **API reference** - Find callable declarations with an explicit `export` prefix
- **Type stub generation** - Create `.d.ts` files
- **Function catalog** - List all available functions
- **Extreme context compression** - Maximum token reduction

### Best For

- Generating API reference docs
- Creating type stubs for untyped code
- When you only need to know "what functions exist"

## Types Mode

### Overview

**Token reduction: 90-95%**

Types mode is the most aggressive transformation - it keeps ONLY type definitions and removes all code, including function signatures.

### What's Preserved

- Type aliases
- Interface declarations
- Enum definitions
- Class declarations (the head, without the body)
- Type parameters
- Generic constraints
- The `export` prefix on TypeScript and JavaScript declarations that the view shows. In JavaScript, types mode shows only class declarations.

### What's Removed

- All implementation code
- Function signatures
- Class methods
- Variable declarations
- Imports (except type imports)

### Usage

```bash
skim file.ts --mode types
```

### Example

**Input (TypeScript):**
```typescript
export interface User {
    id: string;
    name: string;
}

export type UserRole = 'admin' | 'user';

export class UserService {
    async findUser(id: string): Promise<User> {
        const user = await db.users.findOne({ id });
        return user;
    }
}
```

**Output:**
```typescript
export interface User {
    id: string;
    name: string;
}

export type UserRole = 'admin' | 'user';

export class UserService
```

### How to read `export`

In signatures and types, `export` is positive evidence only. A declaration without it can still be exported.
Inside a namespace or ambient module, the prefix refers to that block. The views do not show the block name.

If the parser finds an error in the export statement, even in the declaration body, the views add no prefix.
They also add no prefix for `export default declare class K {}`. Types mode shows `class K`.

The views do not add `export` to a declaration for these forms:

- Export lists: `export { h }` and `export { h as k }`
- Exports of a name: `export default h;` and `export = h;`
- TypeScript import alias: `export import`
- CommonJS: `module.exports = { h }`
- `export` alone on a line before `function f` or `class C` on the next line. The pinned grammar treats the two lines as separate statements. The declaration line has no `export`, as in 3.7.0.

### Use Cases

- **Type system analysis** - Focus only on type structure
- **Schema extraction** - Extract data models
- **Type safety review** - Analyze type definitions
- **Documentation of types** - Document data structures

### Best For

- Analyzing type hierarchies
- Extracting data schemas
- Type system discussions
- When you only care about data structures

## Full Mode

### Overview

**Token reduction: 0%**

Full mode performs no transformation - it returns the original source code unchanged, similar to `cat`.

### What's Preserved

Everything (exact copy of source)

### Usage

```bash
skim file.ts --mode full
```

### Use Cases

- **Testing** - Verify skim is reading files correctly
- **Comparison** - Compare with other modes
- **Passthrough** - Use skim in pipelines without transformation
- **Debugging** - Check if issues are in parsing or transformation

### Best For

- Development and testing
- Verification workflows
- When you need the full source but want consistent tooling

## Pseudo Mode

### Overview

**Token reduction: unverified.** The "30-50%" this section used to state was never derived from a measurement: ADR-008's archaeology traces it to the original pseudo-mode commit (04b5f9f, #70), where it was copied into six files and never re-derived, and ADR-007's own text says "no CI gate defends pseudo's 30-50% reduction target". See the module header of `crates/rskim-core/src/transform/pseudo.rs` for why no single number can carry this mode across languages any more.

Pseudo mode strips syntactic noise (Python parameter type annotations, decorators, statement semicolons) while preserving all logic flow and visibility modifiers. TypeScript and Rust parameter types are preserved as API surface (ADR-007); TypeScript's *type-level* member annotations are preserved on separate grounds — there the annotation **is** the declaration. The result reads like pseudocode: you can follow the program's behavior without the ceremony of a statically-typed language.

### What's Preserved

- All logic (function bodies, control flow, expressions)
- Function and method names
- Class and struct definitions (names and structure)
- String literals and values
- Import statements
- Visibility and export modifiers (`pub`, `export`, `public`, `private`, `protected`, `internal`, `fileprivate`, Swift `open`)
- **Function return types** (`-> float`, `-> Result<T, E>`, `): Promise<User>`) — preserved as API surface
- **Rust lifetimes (`<'a>`), type/generic parameters, where clauses, and attribute items (`#[derive(...)]`)** — preserved as API surface. ADR-007 decided that pseudo mode preserves *return types* because API surface is not syntactic noise; these four kinds are the same class, so the same reasoning extends to them and Rust's strip list is now empty apart from statement semicolons (declaration-terminating and array-length semicolons are preserved — see the `;` entry below)
- **TypeScript type-level member annotations** — the type annotation and `readonly` on an interface or type-literal member (`property_signature`), and on an `index_signature` (`[k: string]: V`, in a class body and in a mapped type too). Here the annotation *is* the declaration: `id: UserId` reduced to `id` leaves a member with no type, and two semantically disjoint union members can collapse onto the same bytes. Deliberately **not** filed under ADR-007, whose scope is return types (and E1's parameters), where the declaration still reads as itself without the annotation

### What's Removed

- Parameter type annotations (`: int`, `: str`) — **Python only**; TypeScript and Rust both preserve parameter types as API surface (ADR-007). Return types are preserved in all languages (see above)
- Non-visibility keyword modifiers (`static`, `final`, Kotlin `open`)
- Decorators (`@Override`, `@cache`)
- TypeScript class **field** type annotations and their `readonly` (`public_field_definition`) — a class field documents an implementation detail and the body still shows its name and initializer, whereas an interface member's annotation is the entire declaration. A class *index signature* is preserved, on grammar grounds rather than location
- Semicolons, where the `;` is statement punctuation. It is preserved where it is not:
  - for-loop headers (`for (let i = 0; i < n; i++)`)
  - TypeScript type-member separators inside an `object_type` / `interface_body` (`interface U { id: string; }`) — language-gated to TypeScript, because Java's `interface_body` admits a bare `;` and also strips semicolons
  - Rust declaration terminators: a bodyless `fn` signature, a unit or tuple `struct` (`struct Id(u32);`), and a trait associated type (`type Item;`)
  - the Rust array-length separator (`[u8; 32]`, `[0u8; 32]`)

  Rust `use`, `let`, `const`, `static`, expression statements, `mod foo;` and `type T = U;` still lose theirs, so Rust pseudo output does not re-parse as a whole — pre-existing and tracked separately
- Non-doc comments at declaration/module scope — same as Minimal mode; module header comments (SPDX, `frozen_string_literal`, provenance lines) are preserved; comments anywhere inside a function are also preserved (they document logic): in its body, in its parameters, in an expression body such as `x => x * 2`, and in closures and lambdas
- Python `self`/`cls` first parameter

### Usage

```bash
skim file.ts --mode pseudo
skim file.py --mode pseudo
skim file.rs --mode pseudo
```

### Example

**Input (TypeScript):**
```typescript
export function processUser(id: string, options: ProcessOptions): Promise<User> {
    const user = await db.find(id);
    if (!user) throw new NotFoundError();
    return transform(user, options);
}
```

**Output:**
```
export function processUser(id: string, options: ProcessOptions): Promise<User> {
    const user = await db.find(id)
    if (!user) throw new NotFoundError()
    return transform(user, options)
}
```

**Input (Python):**
```python
@cache
def calculate(self, x: int, y: int) -> float:
    result = x * y / 100
    return result
```

**Output:**
```python
def calculate(x, y) -> float:
    result = x * y / 100
    return result
```

### Per-Language Stripping Rules

| Language   | What's Stripped                                                                 |
|------------|--------------------------------------------------------------------------------|
| TypeScript | Decorators, `abstract`, class-field annotations and their `readonly`, statement `;` — parameter and return types preserved (ADR-007); type-member and index-signature annotations, their `readonly`, and the type-member `;` preserved |
| JavaScript | Decorators, `;`                                                                   |
| Python     | Parameter type annotations, decorators, `self`/`cls` first param (return types preserved) |
| Rust       | Statement `;` only — declaration-terminating and array-length `;`, lifetimes, type params, where clauses, attribute items, parameter and return types are all preserved |
| Go         | Conservative (no stripping) — Go types are integral to understanding           |
| Java       | Annotations, type params, `throws`, `;`                                        |
| C          | `static`/`extern`/`const`/`volatile`, `;`                                      |
| C++        | Template params, `virtual`/`override`/`final`/`noexcept`, `;`                  |

### Use Cases

- **LLM context with logic** - When the AI needs to follow program flow, not just see signatures
- **Code review** - Focus on logic changes without type annotation noise
- **Pseudocode generation** - Convert typed code to readable pseudocode
- **Teaching** - Show algorithm logic without language ceremony

### Best For

- When you need more detail than Structure mode but less noise than Full/Minimal
- Reviewing logic changes in PRs
- Explaining algorithms to non-experts in a specific language

## Choosing the Right Mode

### Decision Tree

```
Need implementation details? → Use Full mode
    ↓ No
Need logic flow with minimal noise? → Use Pseudo mode
    ↓ No
Need only types/interfaces? → Use Types mode
    ↓ No
Need only functions/methods? → Use Signatures mode
    ↓ No
Need structure + signatures? → Use Structure mode (default)
```

### By Use Case

| Use Case                          | Recommended Mode |
|-----------------------------------|------------------|
| Understand codebase               | Structure        |
| Generate API docs                 | Signatures       |
| Analyze type system               | Types            |
| Initial exploration               | Structure        |
| Extract data models               | Types            |
| Create type stubs                 | Signatures       |
| Maximum token reduction           | Types            |
| LLM context (balanced)            | Structure        |
| LLM context (with logic flow)     | Pseudo           |
| LLM context (aggressive)          | Signatures       |
| Code review (logic focus)         | Pseudo           |
| Pseudocode generation             | Pseudo           |
| Testing/debugging                 | Full             |

### By Language Features

**For TypeScript/JavaScript:**
- Structure: Keeps class structure, method signatures, type annotations
- Signatures: Keeps only function/method signatures, and named arrow functions and function expressions; omits callbacks
- Types: Keeps interfaces, types, enums

**For Python:**
- Structure: Keeps function signatures, class definitions, type hints
- Signatures: Keeps only function definitions with signatures
- Types: Keeps TypedDict, Protocol, type aliases (if using typing module)

**For Rust:**
- Structure: Keeps struct definitions, impl blocks, trait definitions
- Signatures: Keeps only function signatures from impls
- Types: Keeps struct fields, enum variants, type aliases

**For C:**
- Structure: Keeps function signatures, struct/union definitions, typedefs, includes
- Signatures: Keeps only function declarations/prototypes
- Types: Keeps struct/union/enum definitions, typedefs

**For C++:**
- Structure: Keeps class declarations, method signatures, templates, namespaces
- Signatures: Keeps only function/method signatures
- Types: Keeps class declarations, struct definitions, template parameters

## Supported Languages

| Language   | Status | Extensions         | Notes                    |
|------------|--------|--------------------|--------------------------|
| TypeScript | ✅     | `.ts`, `.tsx`      | Excellent grammar        |
| JavaScript | ✅     | `.js`, `.jsx`      | Full ES2024 support      |
| Python     | ✅     | `.py`, `.pyi`      | Complete coverage        |
| Rust       | ✅     | `.rs`              | Up-to-date grammar       |
| Go         | ✅     | `.go`              | Stable                   |
| Java       | ✅     | `.java`            | Good coverage            |
| C          | ✅     | `.c`, `.h`         | Full C11 support         |
| C++        | ✅     | `.cpp`, `.hpp`, `.cc`, `.hh`, `.cxx`, `.hxx` | C++20 support |
| Markdown   | ✅     | `.md`, `.markdown` | Header extraction        |
| JSON       | ✅     | `.json`            | Structure extraction     |
| YAML       | ✅     | `.yaml`, `.yml`    | Structure extraction     |
| TOML       | ✅     | `.toml`            | Structure extraction     |
| C#         | ✅     | `.cs`              | Full grammar, structs/interfaces |
| Ruby       | ✅     | `.rb`              | Classes, modules, methods |
| SQL        | ✅     | `.sql`             | DDL/DML via tree-sitter-sequel |
| Kotlin     | ✅     | `.kt`, `.kts`      | Data classes, coroutines, sealed classes |
| Swift      | ✅     | `.swift`           | Protocols, generics, SwiftUI structs |
| Bash       | ✅     | `.sh`, `.bash`     | Functions + shebang auto-detect; also `#!/bin/sh`, `zsh`, `ksh` |

### Language-Specific Notes

**Markdown:**
- Structure mode: Extracts H1-H3 headers
- Signatures/Types mode: Extracts H1-H6 headers
- Full mode: Original markdown content

**JSON:**
- All modes (structure/signatures/types/full) produce identical output
- JSON is data, not code, so there are no "signatures" or "types" to extract
- Extracts structure: keeps only keys and nesting, strips all values
- Example: `{"name": "John", "age": 30}` → `{name, age}`
- Security limits: MAX_JSON_DEPTH=500, MAX_JSON_KEYS=10,000

**YAML:**
- All modes (structure/signatures/types/full) produce identical output
- YAML is data, not code, so there are no "signatures" or "types" to extract
- Extracts structure: keeps only keys and nesting, strips all values
- Multi-document support: Files with `---` separators process all documents
- Example: `name: John` → `name`
- Security limits: MAX_YAML_DEPTH=500, MAX_YAML_KEYS=10,000
- Note: Anchors and aliases are resolved by the parser (not preserved)

**C:**
- Structure: Keeps function signatures, struct/union/enum definitions, typedefs, includes
- Signatures: Keeps only function declarations/prototypes
- Types: Keeps struct/union/enum definitions, typedefs
- Preprocessor directives (#include, #define) preserved in structure mode

**C++:**
- Structure: Keeps class declarations, method signatures, templates, namespaces
- Signatures: Keeps only function/method signatures
- Types: Keeps class declarations, struct definitions, template parameters
- Namespace blocks preserved with body stripping

**TOML:**
- All modes (structure/signatures/types/full) produce identical output
- TOML is data, not code, so there are no "signatures" or "types" to extract
- Extracts structure: keeps only keys and table names, strips all values
- Example: `name = "my-app"` -> `name`
- Security limits: MAX_TOML_DEPTH=500, MAX_TOML_KEYS=10,000

## Performance by Mode

All modes maintain similar parsing performance (~15ms for 3000-line files). The difference is only in the transformation logic:

- **Structure mode**: Slightly slower (needs to identify and replace bodies)
- **Signatures mode**: Fast (simpler filtering)
- **Types mode**: Fastest (smallest subset to extract)
- **Full mode**: Instant (no transformation)

The performance difference is negligible (<5ms) for typical files.

## Combining with Other Options

### With Token Stats

```bash
skim file.ts --mode signatures --show-stats
# Shows how many tokens each mode saves
```

### With Multiple Files

```bash
skim src/ --mode types --no-header
# Apply types mode to entire directory
```

### With Caching

All modes benefit from caching equally. The cache key includes the mode, so changing modes will cache separately.

```bash
skim file.ts --mode structure  # Cached
skim file.ts --mode signatures # Different cache entry
```
