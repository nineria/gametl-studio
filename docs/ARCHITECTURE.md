# Architecture

```
engine/src/
  main.rs         `gametl-engine api`: JSON lines on stdin/stdout, what the GPUI window (gpui_ui/) talks to
  cli.rs          every action on the command line (`gametl-engine <command>`), report.json + report.html
  api.rs          the window's methods; textpage.rs, picturepage.rs, picturescan.rs, playpage.rs, removal.rs, exchange.rs...
  model.rs        TextUnit, Issue and the other shared shapes
  text.rs         Japanese detection, control-code grammars; masking.rs: masking (⟦n⟧), output validation
  store.rs        SQLite: the game library and settings; project.rs: one project's database, translations + history
  scan.rs         inventory, apply (staging swap), validate, whatever the game type
  provider.rs     OpenRouter client (chat, Batch, catalog); prompt.rs: prompt contract, response parsing
  queue.rs        Batch-first queue, resume/reconcile, chat retry, translation memory, probe
  tasks.rs        the running task and the messages to the window
  wrap.rs, font.rs  control-aware word wrap, fit checks, measuring with the game's own font
  picture.rs      reading and writing pictures, edits; textfind.rs: the local text finder; redraw.rs: AI redraws
  patch.rs        build / verify / install / playable copy; inplace.rs: the English in the game's own folder
  journey.rs      Overview state (next step, attention list)
  keystore.rs, secrets.rs  API key (env var, Windows Credential Manager), log redaction
  adapters/       one per game type (see ADAPTERS.md)
```

Some comments in the code still name a Python file (`gametl/patch.py`, `images.py`): the engine was Python until
2026-11, and git history has it (see RUST_MIGRATION.md). Function names like `Project.apply` in those comments refer to it.

**Why this stack.** One self-contained Rust program is the engine: fast, nothing to install beside it. A GPUI window
(`gpui_ui/`) starts it as `gametl-engine api` and talks to it in JSON lines, so the window holds no game logic; SQLite
(WAL) gives transactional, crash-safe storage for jobs, translations and history in one file per project. Everything the
window does goes through the same functions as the command line.

## Data flow

1. **Import** — `detect()` asks every adapter; the best match creates a project. The adapter lists text-bearing
   files; they are copied into `baseline/` (read-only, SHA-256 recorded) — optionally from an original-language
   overlay folder. The rest of the game is only listed (path/size) and read on demand (images, fonts). Importing
   the same game again resumes the existing project instead of overwriting its baseline.
2. **Inventory** — the adapter extracts `TextUnit`s with stable, locator-based ids (never the source text) and a
   classification: *visible* (translate), *uncertain* (needs a human decision), *internal* (identifier, asset name,
   comparison key — never translated). Unsupported and unrecognized resources are listed before any API spend.
3. **Translate** — units are grouped into *segments* (same source + same context class); the queue masks
   control codes, builds requests with context (kind, speaker, previous line, glossary hits) and submits Batch jobs.
   Every job and request (custom_id → segment keys + full body) is committed before `POST /batches`.
4. **Resume** — `refresh_jobs()` queries every saved job first; completed jobs are imported from the saved request
   mapping. Invalid/missing rows are marked and retried only through normal chat (reasoning disabled, bounded
   backoff, chunk halving). A POST whose outcome is unknown stays `submitting`/`unknown` and blocks its segments
   until it is found in the provider's list or explicitly released — it is never silently resubmitted.
5. **Review** — manual edits and approvals are *locked* statuses that retranslation, memory reuse and cache
   clearing never overwrite; every change is appended to `history`.
6. **Apply** — the adapter rebuilds every changed file from the baseline into `work.staging/`, which then replaces
   `work/`. Applied files and hashes are recorded.
7. **Validate** — engine structure diff vs baseline, control-code multisets on the text actually written,
   choice/branch alignment, asset-reference integrity, JS syntax (Node), layout/fit, image checks, and a
   remaining-Japanese audit that classifies every Japanese string (translated / internal / editor-only /
   needs-review / untranslated / unclassified).
8. **Patch** — only files from the applied manifest, hash-verified against the working copy and compared with the
   originals; forbidden paths (keys, saves, caches, baseline, logs, tools) are refused; the ZIP is re-verified.
9. **English into the game** (`inplace.rs`, default) — the game folder itself becomes the playable English game.
   `<project>/original/` holds hard links to every game file (saves excluded), made when the game is added, and is
   what `Project.source` points to: adapters read the untouched game there while `Project.game` is the real folder.
   Every write into the game folder writes a new file and renames it over the old one (`inplace.replace_bytes`,
   `install_patch`, asar `os.replace`), so the linked original stays. Files GameTL adds are listed in
   `<project>/inplace_added.json` (`inplace.Recording`); `inplace.restore` ("Put Japanese Back") links every original
   back and removes those. Saves are never part of the view. Without hard links (another drive) the game keeps a
   separate "(English)" copy (`patch.playable_copy`), as do games added with Settings → English for new games set
   to a separate copy; `overview.onefolder` moves such a game to one folder (the copy's saves win, both backed up).

## Guarantees

What GameTL guarantees (originals kept, nothing sent twice, only crops uploaded…) and the test behind each, or
"by hand" when none checks it, are listed in [TESTING.md](TESTING.md#guarantees-and-their-tests).
