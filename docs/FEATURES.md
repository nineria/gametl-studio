# Feature checklist

Every feature GameTL Studio has, whether the window has it, and the engine method behind it. **Keep this list up to
date**: when a feature is added, changed or removed, change its row in the same PR, so a later change or port can be
checked against it.

- **Engine** — the Rust program in `engine/` (adapters, translation, checks, pictures, patches). The window and the
  `gametl-engine` command line use it; the window talks to it through `gametl-engine api` (`engine/src/api.rs`).
- **Window** — the GPUI window (`gpui_ui/`) on Windows: `GameTL Studio (live).cmd`,
  `packaging/build_windows.ps1`. The Flutter window it replaced was removed on 2026-11-25
  (git history has it); rows marked ❌ are what that window had and this one doesn't yet.

✅ works · ❌ missing · — not applicable. "API" names the `gametl-engine api` method the window uses.

Last checked: 2026-10-30.

## Library (the left sidebar)

| Feature | Window | API |
|---|---|---|
| Game list with covers, engine and progress, "▶ Running" while the English copy runs (big cover cards on a phone-wide window) | ✅ GPUI | `games`, event `game` |
| Tag chips above the list (each tag, No tags); every game is always shown, no status chips (user decision 2026-11-25) | ✅ | `library_view`, `set_library_view` |
| Search games | ✅ | — |
| Add Game… (folder or file picker) | ✅ GPUI | `check_game`, `add` |
| Drop a game folder on the window to add it | ✅ | `add` |
| Added games are copied into `<library>/game-libs/<engine>/<title>/Game`, their project beside it in `…/<title>/Translation` (`GameTL_SOURCE.txt` names the source; re-adding reuses the copy), so the source folder can be deleted; Library folder → "Move all games into GameTL's game-libs folder" puts games added earlier into that layout (a rename on the same drive, a copy from another drive; earlier game-libs copies and project folders are renamed into place) | ✅ | `add`, `move_to_game_libs` |
| "Game folder missing" shown on the row | ✅ | `games` |
| Remove from Library (put Japanese back, also delete files, Recycle Bin, Delete Forever fallback, "Some files were kept" names what is left) | ✅ GPUI | `remove_files`, `english_inside`, `remove`, `delete_forever` |
| Remove Games Whose Folder Is Gone… | ✅ | `missing_games`, `remove_missing` |
| Rename… | ✅ | `rename` |
| Tags… and show games by tag (any / all chosen tags); search finds tags | ✅ | `set_tags`, `library_view`, `set_library_view` |
| Sort the list | ✅ | `set_library_view`, `games` |
| Choose Cover Picture… / Use Title Screen as Cover; Pictures: Use as Game Cover (the open picture, as shown; GPUI: Picture tools) | ✅ GPUI | `set_cover`, `reset_cover` |
| Show Game Folder / Show Project Folder | ✅ GPUI (right-click a game, game menu) | `games` |
| Window size, sidebar and last game remembered | ❌ | — |
| Phone-wide window (< 720 px): the library and the game are two screens, back with ‹ or Esc | ✅ GPUI | — |
| Page buttons switch Overview / Text / Pictures (Ctrl+1–3; the mouse back / forward buttons go through visited pages) | ✅ GPUI | — |
| Phone-wide Text and Pictures: tap a line / picture to open it, ‹ back to the list | ✅ | `line`, `picture` |

## Overview

| Feature | Window | API |
|---|---|---|
| Next step + "Needs Attention" list (`journey()`) | ✅ | `overview` |
| Game page shows each thing once: name, labels, progress, next step; Text / Pictures tiles; then what needs attention (the pictures count only on its tile). While a task works on the game, its name, percentage and time left stand in place of the translated share and next step. Translate, Check translation and Scan again are also in the Game Menu | ✅ GPUI | `overview`, `run` |
| Language and status labels (Japanese → English; Ready to play / Needs fixes / Batch running) and Explore tiles Text / Pictures that open the page. "Ready to play" and a done Play step only once some lines are in English (a built copy with nothing translated says "Built, but nothing is translated yet"); counts with thousands commas; the price ("Translate 305 lines · about $0.40") under a Translate button | ✅ GPUI | `overview`, `translate_info` |
| Lines GameTL isn't sure are shown in the game: Leave All Untranslated / Translate All on the Overview's Needs attention | ✅ GPUI | `lines`, `decide` |
| Pictures tile says "Not for this game" where pictures can't be edited yet | ✅ GPUI | `overview` (`pictures.supported`) |
| Scan Game / Scan Again notice (`SCAN_VERSION`); scans plugin-rendered choice-help comments, event-script labels, and visible literals inside nested plugin draw scripts; keeps condition-comment and help-command markers internal and drops their old machine/imported translations on rescan | ✅ | `run` scan |
| Check again (GPUI: Game Menu → Check translation); Scan Again icon on the Pictures page (list of pictures made anew; GPUI: Picture tools) | ✅ GPUI | `run` check, `run` scan |
| Pictures: Has Text button (To Check tab) moves a picture the finder missed to the Has Text tab; Undo removes the mark | ✅ | `mark_picture`, `mark_pictures` |
| Translate dialog: languages ("Auto-detect (Japanese)"), Fast/Batch, model with "(default)", its stars, badges and prices, "Rank models by" (Best value / Best quality / Cheapest / Fastest / Cheapest with Batch; see `docs/MODELS.md`), and the estimated charge following every choice ("Batch costs more than Fast" when it does). First-time key setup returns to the translation choices. Opens as one line with the price and Translate (tick boxes: also translate the unsure lines; make the English game when done), the choices behind Change Options; opens by itself right after a game is added. The taskbar button flashes when a task ends while GameTL is in the background | ✅ GPUI | `translate_info` (models, rankings, orders, `unsure`), `translate` |
| Two big jobs run side by side, one per game; adding, unpacking and moving games run alone. Anything else waits in line. Each running job shows its own progress and Cancel task (which also drops what waits for that game); Stop in Activity stops everything; closing the window forgets the line | ✅ GPUI | `translate`, `run`, `add`, `cancel` |
| In-game report (RPG Maker, tools switch on): game errors, plugin warnings and F9 write `GameTL_Reports/report-<time>.txt` (scene, map, running event and command, recent warnings) and a `.png` screenshot next to the game | ✅ | `GameTL_Tools.js` |
| Typed-answer quizzes (RPG Maker MV/MZ; engine option `quiz_bypass`, on by default): a name input checked against a Japanese answer (303 + 111 [4, actor, 1, "ほのお"]) can't be answered in English, so the input window is skipped and the answer counts as right, in every such quiz of the game | ✅ | `apply`, `rmapply.rs` `skip_typed_answers` |
| Text page, Untranslated tab: a Translate button next to Text tools opens the Translate dialog (retries lines that failed; a colour code the model keeps dropping is put back on the third try) | ✅ GPUI | `translate_info`, `translate` |
| Story-aware translating: scenes stay together, each request shows the lines before it (with their English) and the speakers' English names; in Fast mode a scene is translated in order; the game's story is read once first (cast, genders, terms) and its notes ride along | ✅ | `translate` |
| Start Translation Over confirms how many machine or imported translations it clears and keeps manual edits and approvals | ✅ | `translate` redo |
| Ask for the OpenRouter key when missing | ✅ | `set_key`, `key_info` |
| Check Translation | ✅ | `run` check |
| Problems list: "Problems" (must fix) and "Worth a Look" (warnings) filters; each line says what is wrong and how to fix it. For line-count errors, the editor compares explicit lines in the draft and original as you type. | ✅ (Text page) | `lines`, `line` (`issues`), `save_line` |
| Check Batch Jobs | ✅ | `run` resume |
| Make English Copy / Update English Copy | ✅ | `run` build |
| Use One Folder? (move English into the game) | ✅ | `run` onefolder |
| Make a Readable Copy… (a packed or protected WOLF game, with UberWolf) | ✅ | `unpack_info`, `unpack` |
| Languages… (per game) | ✅ (in Translate dialog) | `translate` |
| Game Options… (engine options: auto-fit, YU-RIS unlock gallery…) | ✅ (⋯ menu) | `options`, `set_options` |
| Export Translations… (MTool, CSV, TSV, XLIFF, PO, GameTL JSON) | ✅ (⋯ menu) | `export_formats`, `export_translations` |
| Import Translations… | ✅ (⋯ menu) | `import_translations` |
| Stop the running task. A stopped translation reports that completed translations were saved | ✅ | `cancel` |
| Time left and money spent while working (translation: lines done of all, "about 12 min left") | ✅ | progress events (`lines`, `lines_total`, `left`) |

## Text page

| Feature | Window | API |
|---|---|---|
| Every line with filters and search | ✅ | `lines` |
| Tools ▾ button next to the search (the page's menu) | ✅ | — |
| Edit a translation, autosave on leaving the line, Ctrl+S, Ctrl+Enter; ↑/↓ in the list change lines, Ctrl+F goes to the search (GPUI: a clicked line keeps the keyboard in the list, double-click to type, Alt+↑/↓ while typing) | ✅ GPUI | `line`, `save_line` |
| Clear This Translation asks for confirmation. Cancel keeps the draft; Clear restores the original for that line. | ✅ GPUI | `save_line` |
| Leave Untranslated / Translate It ("Shown to the player?"), "Apply to all lines like this", Leave Untranslated on an untranslated line; the line's problems as "What's wrong" / "How to fix" | ✅ GPUI | `decide`, `line` (`issues`) |
| Find and Replace in translations (case, whole words, regex, only shown lines) | ✅ | `find_changes`, `replace` |
| Show Change History of This Line | ✅ | `history` |
| Choose several lines (Ctrl-, Shift-click): Leave Untranslated / Translate Selected Lines, right-click menu | ✅ GPUI | `decide` |
| Leave Untranslated for All Shown Lines… | ✅ | `decide` |
| Approve All Shown Machine Translations… | ✅ | `approve` |
| Fix Japanese Punctuation in Machine Translations | ✅ | `fix_punctuation` |
| Undo a change to many lines (Leave Untranslated / Translate / Mark as checked / Find and Replace / Fix punctuation): Undo in the message, or Text tools → Undo last change to many lines; refused once the lines changed again | ✅ GPUI | `undo` |

## Pictures page

Engines with pictures: RPG Maker MV/MZ, XP/VX/VX Ace, WOLF (loose picture files under `Data`), YU-RIS, Unity (textures and PNG/JPEG data in asset files), Godot (imported textures with a PNG/WebP file inside, and PNG/JPEG files in the pack).

Picture files GameTL reads, also as edited pictures you import: PNG, JPEG (CMYK too), WebP, BMP (RLE-compressed too),
GIF (its first frame) and TIFF. An edited picture is written back in the format the game had (a BMP uncompressed, a GIF
as one frame with at most 256 colours).

| Feature | Window | API |
|---|---|---|
| Browse pictures by thumbnail, filter and path search. Missing thumbnails appear as the engine generates them in the background. | ✅ GPUI | `pictures`, `thumbs`, event `thumb` |
| Find text in the background (RapidOCR): batch verification of text lines, skip invisible pictures and transparent margins, contrast-aware backing for transparent text, and incremental SQLite result merges. "Scanning pictures N%" as a notch on the home bottom bar (a small chip on a game's pages), a click opens Pictures | ✅ GPUI | `pictures`, event `scan` |
| Stop the background text finder on the Pictures page (stays off for that game until Continue; found text is kept) | ✅ | `picture_scan` |
| Picture status labels update in the browser, sidebar and open picture: To check, Has text, No text found, No text, Kept as is or In English. Saved marks still refresh the list when moving between pictures. Background detection shows boxes on the open, unreviewed original as results arrive. Manually drawn, resized or removed boxes take precedence. The list filters by All, To check, Has text, No text found (to look again at what the finder missed) and Reviewed. | ✅ GPUI | event `found` |
| Find Text Automatically (one picture). GPUI updates the browser count and keeps box edits made during the search. | ✅ | `find_text` |
| Draw / move / resize / delete boxes (Delete or Backspace removes the chosen box) | ✅ GPUI | — |
| AI Redraw of the boxes only | ✅ | `redraw` |
| Next to Check wraps through unchecked pictures matching the current filter and search. Has Text, No Text and Keep As Is advance after the mark is saved. | ✅ GPUI | `pictures`, `mark_picture` |
| Mark pictures with no text found as Done | ✅ | `mark_no_text_found` |
| Undo Last Change | ✅ | `undo_picture` |
| Choose several pictures in the browser or sidebar (Ctrl-click or selection circles to toggle; Shift-click selects a visible range); right-click actions for the clicked picture or selection; right-click the open picture for Picture tools: AI Redraw (shared sheets, `image_ai_many`), Undo, Revert, Has Text / No Text / Keep As Is | ✅ GPUI | `redraw_many`, `undo_pictures`, `mark_pictures` |
| Revert to Original (one picture) | ✅ | `revert_picture` |
| Revert Selected to Original (several) | ✅ | `revert_pictures` |
| Redraw Whole Picture… (opt-in, confirm naming the upload; one or several pictures) | ✅ | `redraw` whole, `redraw_many` whole, `image_model` |
| Draw text myself (no AI) / Add Text to Box | ✅ | `add_text` |
| Export Pictures to Translate / Import Translated Pictures | ✅ | `export_info`, `export_pictures`, `import_pictures` |
| Translate with external AI… (visible in the Pictures toolbar, browser and Picture tools; also offered for unchecked pictures in the right-click menu; Claude, Codex…; gets plain whole pictures plus saved OCR text, confidence/order, and pixel boxes; must inspect the whole image for misses; `only_text: false` sends all still to check) / Reload latest from external AI (Picture tools: takes in pictures saved again after watching stopped) / Stop Waiting; a dialog shows the message to copy, the folder and how many pictures were left out | ✅ GPUI | `agent_start`, `agent_reload`, `agent_stop` |

## Overview

| Feature | Window | API |
|---|---|---|
| Play in English (starting / running / closed): one Play button that makes or updates the English copy first when it is missing or old, then starts the game; "✓ Up to date" or "Changed since this copy"; English copy: Show in Explorer | ✅ GPUI | `play`, `start` |
| Which program starts the game (named on the Overview; changed in Launch settings → Start program; Automatic prefers a "…Patched….exe" and skips patchers/installers, and Godot translates that same patched program) | ✅ GPUI | `set_play` launch_exe |
| Use more memory (32-bit large-address flag); says so when the game can already use 4 GB | ✅ GPUI | `set_play` more_memory |
| Japanese mode: the game sees Japanese Windows (code page 932) — garbled text and Japanese file names fixed in older games (32-bit games, through the speed32 helper) | ✅ GPUI | `set_play` japanese |
| In-game tools switch with its keys and what it can do (F8 panel: RPG Maker MV/MZ and VX Ace, KiriKiri; F7 menu and F6 game speed: WOLF) | ✅ GPUI | `set_play` game_tools |
| Save backups: Back Up Now, every backup with its time and own Restore (asks first), Show in Explorer | ✅ GPUI | `backup`, `restore` |
| Playtest checklist + notes | — not in the window (user decision 2026-11-25); the engine still keeps them | `playtest` |
| Export as .zip… (the whole English copy to share; saves and in-game tools left out, game folder unchanged); the last .zip: Show in Explorer | ✅ GPUI | `export_zip`, `play` |
| Patch file: show in Explorer | ✅ GPUI | `play` |
| Install into Another Copy… (asks before changing the original game) | ✅ | `install_check`, `install_patch` |

## Settings and help

| Feature | Window | API |
|---|---|---|
| OpenRouter key: where it comes from, usage of its limit, a warning when the limit is used up; change, remove (Windows Credential Manager) | ✅ GPUI | `set_key`, `key_info`, `clear_key` |
| Library folder (packaged Windows app: its own folder unless another is chosen) | ✅ GPUI | `hello` |
| Show logs | ✅ GPUI | `hello` |
| Appearance (Automatic / Light / Dark) | ✅ | `settings`, `set_settings` |
| Default language for new games | ✅ | `set_settings` target_lang |
| English for new games: game's own folder or a separate copy | ✅ | `set_settings` english_in_place |
| Text model and picture model defaults (text models with their stars, ordered by "Rank models by" as in the Translate dialog; costs from OpenRouter's prices for a typical line) | ✅ | `settings` (rankings, orders), `set_settings` model, image_model |
| Background picture-text finding on/off | ✅ | `set_settings` auto_find_text |
| Activity log panel (translation: steps 1–3, every request with lines/time/cost, a summary every 10% or minute) with Copy, Clear and Stop; Ctrl/⌘+Alt+L opens it. a panel under the page | ✅ GPUI | log events, `cancel` |
| Menu bar with shortcuts (File / Edit / View / Game / Help) | ❌ (page shortcuts Ctrl+1…4, Ctrl+, , Ctrl+Alt+L; F1 lists every key) | — |
| Report a Problem (F12: note + screenshot into the session log) | ✅ | `report` |
| Session log of clicks, pages, dialogs, crashes (`session.log`, used for live testing) | ✅ GPUI | `note` (task lines: engine) |
| Help (F1) and About | ❌ | — |

## Packaging

| Feature | Window |
|---|---|
| Windows: run from source | ✅ `GameTL Studio (live).cmd` |
| Windows: self-contained build | ✅ `packaging/build_windows.ps1` |

## Engine only (no window needed)

These are in the engine on every platform. The `gametl-engine` command line (`engine/src/cli.rs`) also uses them.

- Game formats: RPG Maker MV/MZ, XP/VX/VX Ace (RGSS), WOLF, TyranoScript, KiriKiri, YU-RIS, Unity (incl. Unity 5.x
  builds without UnityPlayer.dll and some older games' plain-text story scripts, English padded so the game
  breaks lines between words, and comma-separated scenario/data tables kept as TextAssets), Unreal, Godot 3/4 (pack
  inside the program or beside it; text in scripts, scenes and data tables; the game's own English kept, only missing
  lines translated).
- Unity textures: every format Unity lists except YUY2 and RGBFloat, including phone formats (ASTC, ATC, EAC, ETC, PVRTC),
  HDR and signed ones, and the tiled or swapped data of Switch and Xbox 360 games. An edited texture is stored as RGBA32.
- Translation queue (Fast chat and Batch), masking and validation of control codes, layout check and auto-fit. Check warns
  when a name or number code runs into the next word (`%1took`, `\N[1]"…`), as translations made before 2026-11-26 have.
- In-place English with byte-exact "Put Japanese Back" (`inplace.rs`), patches, English copy.
- Unity: old UnityWeb and UnityRaw bundles (Unity 3 to 5.2) are read and written back; Unity editor projects: their
  Localization String Tables are read (text to translate and export, nothing written into the project). Text that isn't
  valid UTF-8 in a Unity game, or isn't valid Shift-JIS in a WOLF game, is kept byte for byte around the translation.
- In-game tools scripts (`GameTL_Tools.js`, `AfterInit2.tjs`, the `GameTL_Tools` script in VX Ace's
  `Scripts.rvdata2`, two GameTL common events in a WOLF game's `CommonEvent.dat`), save backups.
- RPG Maker MV/MZ message files (ExternMessage `data/unique/*.csv`, UskCsvLoader): each `key,"text"` record is read as lines, a run of text lines is one message, `:name[..]` is the speaker, `:script`..`:end` and other `:commands` stay code; written back as new text in place (`SCAN_VERSION` 16).
- Command line only: `private_edits.json` in a project folder (exact text replacements in one game file, e.g. a plugin's code, re-applied on every Apply; patches carry a do-not-share note).
- Command line only: `reimport-patch` (recover translations from an exported patch; RPG Maker MV/MZ, XP/VX/VX Ace, WOLF,
  Tyrano, Unity and Unreal), `gameplay` and `build-patch --with-gameplay` (reviewed changes to game data, off until enabled;
  RPG Maker MV/MZ), `image-detect`, `image-ai` (only the box and its margin are uploaded), `import --project-dir --adapter`.
- Recycle Bin / Trash: `engine/src/library/trash.rs` (Windows shell delete with Undo, asks before anything too big for the Bin
  would be deleted for good). The engine needs no Qt.
