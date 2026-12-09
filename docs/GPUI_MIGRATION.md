# Plan: moving the window from Flutter to GPUI (started 2026-11-21)

The engine is already Rust. The new window is a Rust GPUI app in `gpui_ui/`, next to `flutter_ui/`. Both talk to the
same `gametl-engine api` (JSON lines; the contract is `flutter_ui/lib/engine.dart` and `engine/src/api.rs`), so both
open the same projects, translate the same way and build the same patches. Flutter stays as a fallback
(`GAMETL_FRONTEND=flutter`) until GPUI replaces it.

The user reviews only the finished UI: each phase goes on without asking for a review of the window in between.
The new look ("Design" below) comes after phase 4, before that final review.

## Phases

| # | Phase | Work | Ready when | Status |
|---|---|---|---|---|
| 1 | **Open a real library** | `gpui_ui/` crate; start the engine, call `hello`, `games`, `library_view`, `overview`; same library folder (`GAMETL_HOME`). GPUI and its lockfile pinned (upstream still breaks things). | On Windows and Apple Silicon, opens an existing library and shows the same games and Overview counts as Flutter. | Done (#164); Mac not tried |
| 2 | **The two hardest interactions** | Editable translation list and a picture preview with draggable boxes: Japanese/Chinese input, keyboard moves, save on row change, screen → picture pixels. | An edit survives switching games and reopening; a box drawn/resized on a scaled picture selects the right source pixels. | Done (#166, #167); Mac not tried |
| 3 | **The daily workflow** | Library search, tags, covers, dropped folders, settings, Overview Scan → Translate → Check → Play. Engine output read off the UI thread; replies matched by request id; task and game events routed on their own. | A fixture game is added and scanned; progress, Stop and failures show; closing during a task lets the engine finish saving; a pending Batch job is never sent twice. | Done (#168) |
| 4 | **Everything Flutter does** | Text review, multi-select decisions, Find and Replace preview, Pictures OCR and redraw, Play settings, patch export/install, restore/remove dialogs, F12 reports. `flutter_ui/test` and `docs/FEATURES.md` are the checklist. | On copies of one fixture project both windows give the same saved edits and patch contents; a crop redraw sends only the box; restoring originals gives their bytes back; player saves untouched. | Done (#169–#181; tag chips #186) |
| 5 | **Launchers and packaging** | GPUI Windows ZIP and Mac `.app` with the engine, OCR models, 32-bit Windows helper + DLL, Mac signing and library discovery. Flutter kept as a fallback during the trial. | Each packaged app starts outside the checkout, opens an existing library and goes from review to patch. Then the live launchers and release scripts use GPUI. | Mostly done early (#168): launchers and `packaging/` build GPUI. Left: packaged Mac app tried on Apple Silicon |

## After the phases
1. Run the GPUI window on the Apple Silicon Mac (no phase has been tried there yet).
2. **The new look** (see "Design"), page by page, then the user's review.
3. Remove `flutter_ui/` and the `GAMETL_FRONTEND=flutter` fallback once the trial is over.

## Design (user decision 2026-12-09: a Mac app after Apple's guidelines; replaces the PS5 look of 2026-11-25)
- One window, two columns: the library sidebar (Filter, Add game, search, tag chips, one row per game) and the page
  with a toolbar (game name, Overview | Text | Pictures, Game menu, Activity, Settings). No Home button; Esc
  goes to the Overview.
- Play is part of the Overview (2026-12-09 F12 round): the Play Game button in the top card, then the game folder,
  in-game tools and save backups. Dialogs set each name beside its control, with section headings; F12 works on top
  of them. The mouse's back / forward buttons go through visited pages. Pictures can sit on dark, grey, white, green or blue.
- Overview (2026-12-09): a top card with a large cover (the first letter without one) beside the name, progress and a
  large main button; under it Text / Pictures and "Needs Your Attention", with the play cards in a second column when
  the page is at least 1000 px wide.
- Flat neutral surfaces in dark and light, one blue accent for the main button and what is chosen, rounded-rectangle
  controls 28 px high, segmented controls. A dialog's default button is blue; Delete / Remove are red text instead.
- Corners: cards, panels, dialogs and menus `rounded_xl`; controls, rows and boxes inside them `rounded_md`. Insets 16 px
  (`p_4`) around the page and inside cards; icons 16 px.
- Motion (`look::appear`): only dialogs (slide down) and messages (slide in from the right) move, a spring without
  bounce; switching and menus are instant; the system Reduce Motion stops it.
- The Mac menu bar (`menu_bar` in main.rs) lists every command; Windows has none.
- All colours live in `gpui_ui/src/look.rs`; never hard-code a colour elsewhere. The rem is 14 px (body about 12-13 pt,
  nothing under 10 pt). White on the blue stays above 4.5:1.
- A clickable piece goes through `button()`, `button_with_id()` or `icon_button()` so the session log names it.
- Screenshots for checking: a scratch `GAMETL_HOME` with made-up games and an empty `GAMETL_KEY_SERVICE`; never the
  user's library or key.

Still true from the earlier passes: no status tabs or Playtest card; Lucide icons, never emoji; messages are an alert
at the bottom right; click menus at the pointer; Pictures has its own sidebar of pictures.

Next: the user's second round of testing.

## Phase 4: what is left
Phase 4 was finished on 2026-11-25 (the tag chips with the new design). Checked 2026-11-25 against
`flutter_ui/lib` (Flutter file:line in brackets). Every engine method Flutter calls is reachable from GPUI; the rest are window gaps. "Partial" says what GPUI has now.

Done in GPUI (checked): add game (folder/file, drop), search and sort, remove missing games, rename and tags, covers,
Game Options, export/import translations, unpack, one folder, Batch jobs, key setup, Start Over confirm, Stop with time
and cost; Text filters, search, multi-select, Find and Replace with preview, history, keep/approve, fix punctuation,
Clear confirm, line-count hint; Pictures Next to Check, find text, redraw boxes, Redraw Whole Picture confirm, draw text
myself, undo/revert, multi-select actions, export/import PNGs, no-text marks, text finder start/stop; Play export .zip,
install patch, playtest notes, launch settings (Wine, memory, start program); Settings appearance, language, models,
English in place, auto find text, key change/remove/usage; F12 Report a problem; session log of games, pages,
clicks, dialogs and crashes (`gpui_ui/src/session.rs`); Library right-click menu, Show Game/Project Folder, status
chips, engine + progress + "▶ Running" on rows, "Some files were kept", Esc back on a narrow window; Overview language
and status labels, Explore tiles, step buttons off while a task runs (a done Check step's "Check Now" is Flutter's
"Check again"); Text "Shown to the player?" with Apply to all lines like this, Keep Original on untranslated lines,
What's wrong / How to fix cards, right-click line menu, ↑/↓ in the list, Ctrl/⌘+F; Pictures Use as game cover,
Scan again (both in Picture tools), "Scanning pictures N%" chip, AI Agent dialog, Delete/Backspace removes a box;
Play status (Up to date / Changed, Starting… / Running), Show in Explorer for the copy, backups, .zip and patch,
in-game tools switch with keys and features, "already 4 GB" note, every backup with its own Restore; Settings
key line (where it comes from, usage, over-limit warning), library folder, Show the logs folder; Translate dialog
price following every choice, model prices and "(default)", "Auto-detect (language)", "Batch costs more";
shortcuts Ctrl/⌘+1–4, Ctrl/⌘+, and Ctrl/⌘+Alt+L; Activity panel Copy, Clear and Stop.
