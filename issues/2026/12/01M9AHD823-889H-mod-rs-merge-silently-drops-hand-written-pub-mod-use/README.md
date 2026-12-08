---
id: 01M9AHD823889HKJXESVSNXEKW
number: 4
title: "Regenerating a mod.rs silently deletes hand-written pub mod, pub use and use lines outside the CUSTOM markers, because the unprotected-code warning ignores those line prefixes"
type: bug
status: done
priority: p1
reporter: faridlab
labels: [schema-generator, rust, data-loss, mod-wiring]
created: 2026-12-08T09:58:00Z
updated: 2026-12-08T18:00:00Z
---

Found in v0.44.2 while regenerating a consumer service in full.

## Problem

A generated `mod.rs` is rebuilt whole. Only the text inside `// <<< CUSTOM` ... `// END CUSTOM` blocks is carried over from the existing file. A hand-written `pub mod`, `pub use` or `use` line that sits anywhere else (for example after the last END marker, where it was appended by hand) is deleted by the regeneration.

The generator has a warning for exactly this case ("N unprotected custom line(s) that may be lost"), but the detector skips every line that starts with `use `, `pub use `, `mod ` or `pub mod `, on the idea that such lines "vary cosmetically between regens". In a `mod.rs` those lines are the whole content, so the loss is silent: no warning is printed and the run reports success. The build breaks later with unresolved imports.

## Reproduction

1. A generated `src/domain/repositories/mod.rs` that ends with a hand-added line after the CUSTOM block:

   ```rust
   // <<< CUSTOM
   pub mod store_shipping_fee_repository;
   // END CUSTOM
   pub mod message_reaction_repository;      // hand-added, outside the markers
   ```

2. Run `metaphor-schema generate . --force`.
3. Result: `pub mod message_reaction_repository;` is gone, and no warning names it. `cargo check` then fails with E0432 in the code that imports it (`application/services/message_reaction_service.rs`).

Scale in the real service, counting hand lines present before and absent after one full regeneration, with no warning for any of them:

| File | Lines lost |
|---|---|
| `src/presentation/http/mod.rs` | 14 |
| `src/infrastructure/persistence/mod.rs` | 18 |
| `src/application/service/mod.rs` | 8 |
| `src/presentation/dto/mod.rs` | 7 |
| `src/domain/repositories/mod.rs` | 1 |
| `src/exports/mod.rs` | 1 (a doc comment) |

About 50 lines in total. The generator's own summary for that run said "20 custom code warning(s)", and every one of those 20 was an unrelated old-generator line, so the summary gave no hint of the 50 real losses.

## Where in v0.44.2

- `src/commands/schema/merge/custom_blocks/unprotected.rs`, `detect_unprotected_custom_code`: the `boilerplate_prefixes` list (lines 41-70) contains `"use "`, `"pub use "`, `"mod "` and `"pub mod "` (lines 42-45), and line 98 skips any line with one of those prefixes. Line 101 also skips every line of two characters or fewer.
- `src/commands/schema/generate/write.rs`, `route_merge`, lines 339-364: the warning is only produced from that function's result, and `merge_rust_mod_custom` then writes the file without those lines.
- `src/commands/schema/merge/custom_blocks/mod.rs`, `merge_rust_mod_custom` (lines 70-92): only CUSTOM regions are re-inserted.

## Expected

Either the line survives, or the run says plainly which hand line it is about to remove and in which file. A regeneration never deletes a hand-written module declaration or re-export without telling the user.

## Suggested fix

- Remove `use `, `pub use `, `mod ` and `pub mod ` from `boilerplate_prefixes` when the file is a `mod.rs` (or always: a line that is not in the regenerated text and is outside CUSTOM is, by definition, something that will be lost). A line that really is a cosmetic reflow is already matched when it appears in the generated text, because the comparison is on trimmed lines.
- Make the warning loud for these lines: list each file with the exact lines, and exit non-zero under `--force` unless an explicit flag allows the loss.
- Better: for a `mod.rs`, keep every existing `pub mod` and `pub use` line that the generator did not emit (and that is not a duplicate), appended inside the file's trailing CUSTOM zone, so the merge cannot lose a declaration.
- Add tests: a hand `pub mod x;` after the last END marker produces a warning (and, with the better option, survives).
- Related: the warning's hint (`write.rs` line 356) shows only a `// <<< CUSTOM CODE START >>>` line; it should show a complete pair that the merge honours, for example `// <<< CUSTOM` ... `// END CUSTOM`.

## Resolution

Fixed in commit `2c2a30c`, released in 0.44.3. Tests that fail on the old code and pass with the fix:

- `custom_blocks::mod_rs_declaration_carry::hand_pub_mod_after_last_end_marker_survives_exactly_once`
- `custom_blocks::mod_rs_declaration_carry::hand_pub_use_outside_markers_survives_with_its_attribute`
- `custom_blocks::mod_rs_declaration_carry::declaration_the_generator_emits_is_not_duplicated`
- custom_blocks::unprotected::tests::reports_hand_pub_mod_line_missing_from_generated_text
- custom_blocks::unprotected::tests::reports_hand_use_line_in_a_non_mod_file
