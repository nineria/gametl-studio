# Tests and demonstrations

Run everything: `cd engine && cargo test` (seconds), then `cargo build --release` there and
`cd gpui_ui && cargo test --locked -- --include-ignored` for the window (it drives the real engine). No test calls the
real API or touches your saved key, and no test uses the real Recycle Bin.

| Kind | Where |
|---|---|
| The real program on a made-up game, with stand-ins for OpenRouter (Batch, image model): commands, Put Japanese Back, Batch jobs never sent twice, crop-only uploads | `engine/tests/commands.rs` |
| The scripts put into games, run under Node.js (skipped without it); the VX Ace script checked for balance | `engine/tests/game_scripts.rs`, `engine/tests/fixtures/` |
| Control codes, `\\nCan`/`\\acThe` false positives, trailing ideographic space, refusals, URLs, quoted arguments, punctuation | `engine/src/text/masking_tests.rs` |
| Everything else small: formats, saved key, wrapping, time left | unit tests next to the code |
| The window: pages, dialogs, edits, pictures, tasks, with the real engine and a scratch library | `gpui_ui/src/workflow_tests.rs` |
| Japanese mode and the 32-bit game helper: a probe program started through it sees code page 932 and reads/writes Shift-JIS file names (Windows: `cargo test --target i686-pc-windows-msvc --manifest-path engine/speed32/Cargo.toml`) | `engine/speed32/tests/locale.rs` |

New behaviour gets a hand-written test. The replay recordings were removed (they pinned the exact prompt and ran slowly).
Real-game checks were done by hand while moving to Rust and are described in `RUST_MIGRATION.md`.

## Guarantees and their tests

A guarantee marked "by hand" has no automatic check: the replay recordings that covered it were removed.

| Guarantee | Test |
|---|---|
| Saves and secrets never ship in a patch | `patch::saves_and_secrets_never_ship` |
| Rescanning restores internal plugin condition/help markers while preserving translated dialogue and help text | `plugin_comment_and_help_command_markers_are_not_display_text` (rmextract unit test), `rescan_restores_plugin_markers_and_keeps_visible_translations` (tests/commands.rs) |
| Names a plugin looks up (TRP_Skit characters and positions) are never translated; its display name follows the speaker name | `skit_names_are_lookups_that_follow_the_speaker_name` (rmextract unit test) |
| A patch can't write outside the game folder (`..`, drive letters, leading slashes) | `patch::a_patch_cannot_write_outside_the_game_folder` |
| English in the game folder: original kept, Put Japanese Back byte for byte, saves untouched | `put_japanese_back_restores_the_game_folder_byte_for_byte` (tests/commands.rs) |
| Only the picture crop is uploaded | `image_ai_sends_only_the_crop` (tests/commands.rs) |
| A lost translation comes back from its patch | `a_lost_translation_comes_back_from_its_patch` (tests/commands.rs) |
| Gameplay changes are opt-in and named in the patch | `gameplay_changes_are_opt_in_and_named_in_the_patch` (tests/commands.rs) |
| A garbled chat answer is retried and never stops the translation | `a_garbled_chat_answer_does_not_stop_the_translation` (tests/commands.rs) |
| Batch answers imported once, never sent again on resume | `batch_answers_are_imported_once_and_never_sent_again` (tests/commands.rs) |
| Lost POST reply reconciled from the provider's list, not resubmitted | `a_lost_batch_reply_is_found_again_not_sent_twice` (tests/commands.rs) |
| Unknown job blocks its lines until released | `an_unknown_batch_job_blocks_its_lines_until_released` (tests/commands.rs) |
| 404 on a just-created job is not a failure | `a_new_batch_job_answering_404_is_checked_again_not_resubmitted` (tests/commands.rs) |
| Only invalid rows retried by chat | none (by hand) |
| Your own edits survive translating again from the start | `your_own_edits_survive_translating_again_from_the_start` (tests/commands.rs) |
| Control-code / choice / asset regressions block the patch | masking tests (`engine/src/text/masking_tests.rs`) for the codes; the block itself by hand |
| Delete Forever takes only what the Bin refused | `delete_forever_takes_only_what_the_bin_refused` (tests/commands.rs) |
| Japanese mode: a 32-bit game on a non-Japanese PC opens Japanese file names and shows Japanese text | `japanese_mode_reads_shift_jis` (engine/speed32/tests/locale.rs); a real game by hand |
| Two games’ tasks run side by side, never two on one game, library tasks alone | `two_games_run_together_and_no_more` (`engine/src/tasks.rs`) |
| A waiting job starts by itself when a slot opens | `two_games_run_together_and_a_waiting_job_starts_by_itself` (window) |

## Live demonstration (real OpenRouter, 2026-09-30)

Game: reference game B (RPG Maker MV 1.6.2, `www/`, encrypted assets), untouched source
(3,362 files; size/mtime snapshot identical before and after).

* Import + inventory: 5.7 s, 15,780 units, 3 unreferenced data files and 38 disabled plugins reported.
* Probe: chat OK (`deepseek/deepseek-v4.1-flash` via Together/AtlasCloud, controls preserved); Batch job created,
  first GET answered 404 (fixed: treated as "not visible yet"); re-probe re-checked the same job instead of
  submitting another; still queued after 35 min.
* Translation (chat, at the user's request): 13,362 units / 298k chars in 5.1 min; 270 segments needed a retry.
  Later rule improvements added ~1.5k units (notifications, map popups, glossary, achievements), translated in
  minutes; total ≈ $0.16.
* The Batch probe job completed after ≈1.5 h and validated ("USABLE", DeepInfra, `deepseek-v4.1-flash-20260910`);
  across three probe runs it was submitted exactly once.
* Final state: 14,892 units translated, 0 validation errors, **static-complete**; validation 35 s (was ~10 min
  before the parsed-file cache); verified patch of 92 files (8.2 MB); playable copy built beside the original;
  original folder re-verified against the import inventory (0 changed / 0 missing files).
* 2026-10-01, title logo via crop-only AI redraw (`google/gemini-3.1-flash-image`): a 564×282 crop of the
  1280×720 title was sent. Attempt 0 duplicated a word ("The THE VILLAINESS"); attempt 1 with explicit line layout
  was correct (OCR read-back 100 %). Changed pixels in the installed copy: exactly the box (365,80)–(905,338);
  encryption header, size and alpha unchanged. Patch now 93 files.
* Validation found and led to fixes for: editor backup files, MV plugin-command keywords, quoted arguments,
  offset-shifted asset checks, results leaking to internal units, labels/keywords/comments in the audit, glossary
  tags, quest strings in variables, parameter-name aliases, lookups by translated names.

## Local picture scanner

`cargo test --release --locked --manifest-path engine/Cargo.toml scan_fixture_accuracy_and_speed -- --ignored --nocapture`
runs the real bundled OCR models on synthetic Japanese menus, 16-pixel text, mixed black/white transparent lettering,
grey transparent lettering and a fully transparent image. It checks recognized words and original-image box coordinates,
and prints timings without imposing hardware-dependent speed limits. No game files or remote AI are used.

`cargo test --release --locked --manifest-path engine/Cargo.toml large_scan_cache_save_speed -- --ignored --nocapture`
compares the old complete-cache read/write with SQLite merging in a synthetic 5,000-picture project. Normal tests check
that saving one picture preserves other results and rolls back both boxes and OCR if either write fails.
