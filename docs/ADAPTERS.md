# Engine adapter contract

> Written when the engine was Python. The code is now in `engine/src/adapters/` (`rpgmaker.rs` and `rm*.rs`, `unity.rs`,
> `unityfile.rs`, `unreal.rs`, `ue*.rs`, `tyrano.rs`, `kirikiri.rs`, `rgss.rs`, `wolf.rs`, `yuris.rs`, `godot.rs` + `gd*.rs`, `catalog.rs`). The formats and
> rules below still hold; file names ending in `.py` and the steps for adding an adapter in Python are from that time. New game types
> implement the `GameType` trait in `engine/src/adapters.rs`.

Adapters live in `engine/src/adapters/` and implement `EngineAdapter` (`adapters/base.py`). Register with
`register(MyAdapter())` and add the module to `adapters()`. The UI, queue, store, review editor, glossary and patch
builder never import an adapter directly.

| Method | Contract |
|---|---|
| `detect(path)` | Return `DetectResult(adapter, engine, version, confidence, content_root, title, details, warnings)` or `None`. `path` may be an exe, folder or file. Confidence < 0.5 = recognised but unsupported. |
| `capabilities()` | List of `Capability(name, status, note)`; status ∈ implemented / partial / planned / unsupported. Shown in the UI and reports; anything not implemented is never counted as success. |
| `baseline_files(game, det)` | Game-root-relative text-bearing files to snapshot (role per file). |
| `inventory(baseline, det, source, options)` | `InventoryReport`: counts by scope/kind, characters, uncertain counts, **unsupported** and **unrecognized** resources, image candidates, samples, notes. No API calls. |
| `extract(...)` | `TextUnit`s with stable locator ids, context, speaker, grammar, line policy, width/line limits, classification. |
| `check_unit(unit, text)` | Engine-specific per-edit checks (e.g. no line break in a choice). |
| `apply(baseline, work, det, source, units, translations, options)` | Write outputs into a fresh staging tree from the baseline; return changed files (role) and issues. Must be deterministic and idempotent. |
| `validate(...)` | Structural validation of `work` against `baseline`; return `Issue`s. |
| `package(work, det, applied)` | Patch layout (relative paths) and install notes. |
| optional | `measurer`, `recover_translations` (patch re-import), `apply_json_edit` (gameplay module), `image_support`. |

Engine-specific control codes are expressed as a grammar name on each unit (`text.GRAMMARS`); engine-specific
widths via the adapter's measurer.

## RPG Maker MV/MZ (tier 1)

* Detection: `data/System.json` + `js/` under `www/`, `package.nw/` (an NW.js game) or the game root; MV/MZ and version from core script headers;
  encryption flags/key; warns about traces of an earlier translation.
* Units: database fields, System terms/messages, map display names, 401 message blocks (re-wrapped to the measured
  window width; recurring first-line speaker names kept separate), MZ speaker names, 102 choices (402 labels are
  synced), 105/405, 320/324/325, 355/655 + 122 + 111 + move-route script literals (call-context classified),
  MZ 357 arguments (`@arg` types), MV 356 arguments (keyword never translated; single-argument commands keep one
  argument via non-breaking spaces), plugin parameters of enabled plugins (nested JSON, `@type`/`@option`/struct
  aware; key words classify the rest), string literals in enabled plugin source, custom data files loaded by a
  plugin, root documents (cp932/UTF-8 preserved), `package.json`/`index.html` titles.
* Never translated: asset names (any value that names an existing file in a technical field), `@type file/select/
  number…` values, comparison/lookup literals, console/debug messages, keywords of plugin commands.
* Apply writes JSON compactly, keeps `plugins.js` shape, re-escapes JS literals for their quote type.
* Validation: see ARCHITECTURE.md. Unreferenced data files (editor backups such as `CommonEvents - コピー.json`)
  and disabled plugins are reported as unsupported, not translated.
* Locked pictures of games with a `js/LQ_Assets.js` loader (`LQA1`, AES-256-GCM, the key read from that script) are
  opened for the Pictures page and locked again when edited (`adapters/lqassets.rs`).
* Images: `.rpgmvp`/`.png_` decrypt/encrypt (key from System.json or recovered from a PNG header), text-region edits
  or same-size replacement; dimensions, alpha, untouched pixels and header are verified.

## Unreal Engine (tier 2)

Code: `engine/src/adapters/unreal/` — `pak.py` (read .pak v3–11, write an uncompressed v11 pak with path-hash and
directory indexes), `iostore.py` (read-only .utoc/.ucas), `locres.py` (.locres v0–3 read/write, FText scan),
`cityhash.py` (CityHash64 v1.1 for v3 locres key hashes), `game.py` (find the project folder, localization target,
collect texts).

* Detection: `<root>/<Project>/Content/Paks/*.pak` (+ `Engine/`); engine version from the `++UE5+Release-5.x`
  string in the shipping exe; title from `ProjectName` in the packed `DefaultGame.ini`; native culture and cultures
  from the packed `.locmeta`. Encrypted archives are recognised but not supported (confidence 0.3).
* Units: every Base-history FText (`flags, 0, namespace, 32-hex key, source`) found in the game's own cooked
  packages (≤ 8 MB; engine content skipped), plus string-table assets (`ST_*`). uid = `key` or `namespace/key`;
  locator = `[namespace, key, CRC32(UTF-32 source), had CRLF]`. The game's own `.locres` is often older than the
  assets (keys moved to a namespace, text edited) and is used only when no package can be read. Results are cached
  in `<project>/unreal_texts.json` (keyed by archive sizes/mtimes). Grammar `unreal`: `{args}`, rich-text tags,
  box-drawing cue marks such as `│`; line breaks preserved.
* Apply: `.locres` for the native culture and `en` (the game's own `en` entries kept) in
  `<Project>/Content/Paks/GameTL_English_P.pak` (the `_P` suffix makes the engine prefer it). Validation reads the
  pak back and checks every translated key with its source hash, plus the shared control-code/line checks.
* English copy: started with `-NotInstalled` so its saves live in `<copy>/<Project>/Saved` instead of the shared
  `%LOCALAPPDATA%/<Project>/Saved`; the player's saves are copied in once, and `Play in English.cmd` does the same
  outside the app. Save backups before each Play work as for RPG Maker.
* Format checks: the game's own locres files round-trip byte-exactly; CityHash64 matches the reference for every
  length; `tests/test_unreal.py` builds a synthetic packaged game; `GAMETL_UNREAL_GAME=<folder>` runs a real one.

## WOLF RPG Editor (tier 2; packed games through an unpacked copy)

Code: `engine/src/adapters/wolf/` — `fmt.py` (GameTL's own reader/writer; layout notes from the MIT-licensed WolfTL,
checked against real games, no code copied), `__init__.py` (adapter).

* Files: `Data/MapData/*.mps`, `Data/BasicData/CommonEvent.dat`, `DataBase` / `CDataBase` / `SysDatabase`
  `.project` + `.dat`. Strings are `uint32 length` + Shift-JIS (2.x) or UTF-8 (3.x, `U` in the header) bytes ending in
  a zero byte; nothing points at offsets. A file is *walked* once (every string gets a semantic path such as
  `event/3/page/0/cmd/12/str/0`) and written by splicing new strings into a copy of the original bytes. A walk must end
  exactly at the end of the file. Both real test games re-save byte-identically.
* Units: messages (101; a first line that is a speaker name — 【Name】, or a short name followed by 「… — is its own
  `speaker` unit), choices (102), text pictures (150, string type), database string fields (not file-name fields).
  Set string (122) values are translated (menu lines, counters); strings passed to common events (210/300) and set
  database (250) values go to “Needs a decision”; any string that is also a key (string condition 112, label 212/213, a common event / database / event name) is skipped.
  Comments, labels, names and file names are never touched. `\r[漢字,かな]` ruby is reduced to its base text.
* Grammar `wolf`: RPG Maker-style `\x[..]` codes, `\-[n]`, `@n` face numbers on their own line, `<C>/<R>/<L>`;
  other `<…>` is text (menu lines like `<装備を外す>`).
* Wrapping: WOLF doesn't wrap, so messages are wrapped to the box width taken from the game's own lines (99.5th
  percentile, half-width characters = half a cell); database descriptions keep their line count as a layout check.
  Database line breaks stay `\r\n`. Shift-JIS games get close replacements for characters they can't hold (é → e).
* WOLF 3.5: maps (version ≥ 0x65), `CommonEvent.dat` (0x93/0xCC) and database `.dat` (0xC4) keep a short header and
  LZ4-compress the rest (`[size][packed size][block]`); maps ≥ 0x67 and 3.5 common events add a length-prefixed
  extra field after every command and any number of tile layers. They are walked unpacked and written back as a
  stored LZ4 block (one literal run, valid for every LZ4 reader).
* Database types whose first text field drives the entry names (games look entries up by name: “[DB operation] the
  data name does not exist”) keep that field; their display fields are translated. Found by running a real WOLF Pro
  game with English data.
* Set-string values that are dialogue or narration (a line opens 「『（ or reads as a sentence) are handled like
  messages (speaker line apart, wrapped); lists such as menus keep their lines.
* Packed `Data.wolf` and WOLF Pro protection (`wolf/unpack.py`): GameTL doesn't re-implement WOLF's archive
  encryption (it differs per WOLF version and per Pro game). The Overview offers **Unpack a Copy…**: the game is
  copied (without saves) to “<game> (unpacked)” beside it, `UberWolfCli -u -o <Game.exe>` (UberWolf by Sinflower,
  MIT, https://github.com/Sinflower/UberWolf; v0.6.4 downloaded once after the user agrees, SHA-256 checked) unpacks
  the copy and lifts Pro protection, the archives are removed from the copy, and the copy replaces the packed entry in
  the library. Checked on a real WOLF 3.33 Pro game: it starts from the plain `Data` folder, also with GameTL's English.
* Pictures: every PNG/JPEG/BMP under `Data/` (not `MapChip`, `CharaChip`, sound folders; under 24 px left out) is on
  the Pictures page; title names first, then `Data/BasicData` and menu/button names. An edited picture is written
  into `work/Data/…` at the same path (the copy replaces the game's file; sizes are checked). Pictures inside a
  packed `Data.wolf` are read after Unpack a Copy.
* In-game tools (`wolftools.rs`, F7): WOLF has no script layer, so the tools are two GameTL common events put into the
  last two empty slots of the English copy's `CommonEvent.dat` — the tools event (parallel, always; its condition is its
  own Cself99 = 0, since the empty slot's "normal variable 0 = 0" is changed by games) with the F7 menu (walk through
  walls / walking speed (the game's own, or WOLF speed 3–6) via the hero's move route, instant text via system variables 9 and 11, quick save to slot 99,
  quick load, places from the game's own hero transfers named by the system database's map names), and a loader.
  Games set the hero's speed and the text speeds themselves (FalseMyth2: every frame, and before every speech bubble),
  so switched-on settings are applied again every frame, after the game's own events. F7 because WOLF keeps F8
  (title-bar info), F4, F5, F9, F11 and F12. WOLF refuses to load a save inside a parallel event, so Quick load books
  the loader, a normal event.
* Game speed (F6, ×1–×5, Windows): WOLF has no speed an event can change, so Play starts a 32-bit WOLF game with the
  tools on through `gametl-speed32.exe` (`engine/speed32`, built for i686-pc-windows-msvc), which loads
  `gametl_speedhook.dll` into it. The DLL points the game's imports of QueryPerformanceCounter, GetTickCount(64),
  timeGetTime (and GetProcAddress for them) at a clock that runs N times faster; F6 steps the speed and the window
  title shows `[GameTL ×N]`. The tools event sets WOLF's frame skip (system variable 33) to 2, so the game skips
  drawing when it falls behind: measured in a WOLF 3 game, ×5 gave ≈ 1.7× real speed while drawing every frame and
  ≈ 4.6× with frame skip. Taking the tools out puts
  both slots back byte for byte.
* Japanese mode (Launch settings, any 32-bit game on Windows, not only WOLF): the same helper with
  `GAMETL_HOOKS=ja` (`speed,ja` with the WOLF speed). The DLL answers code page 932 / LCID 0x411 to the game's own
  modules (also DLLs loaded later and calls looked up by name), asks for Shift-JIS fonts where the game asks for the
  default character set, and points ntdll's ANSI conversions (RtlMultiByteToUnicodeN & co.,
  RtlAnsiStringToUnicodeString and back) at the 932 table: Windows 11 no longer lets a running program swap its code
  page tables, and the 32-bit PEB has no table pointers. So CreateFileA/FindFirstFileA, window titles and message boxes
  read and write Shift-JIS. `engine/speed32/tests/locale.rs` checks it with a probe program. Played in a WOLF 3 game; no game speed (no system variable for it).
* Not yet: the title in `Game.dat`. Tests: `tests/test_wolf.py` builds a small WOLF game
  (`tests/fixtures/wolf_builder.py`); `GAMETL_WOLF_GAMES=<folder>;<folder>` runs real ones (read-only).

## TyranoScript / TyranoBuilder (tier 2)

Code: `engine/src/adapters/tyrano/` — `ks.py` (scenario lines), `asar.py` (Electron archive read + rebuilt copy),
`__init__.py` (adapter).

* Detection: `tyrano/` + `data/scenario/` in the game folder, `resources/app`, `www/`, or inside `resources/app.asar`.
  For Electron builds the program's fuses are read (sentinel `dL7pKGdnNz796PbbjQWNKmHXBZaB9tsX`; checked with REA
  on a real game: EmbeddedAsarIntegrityValidation and OnlyLoadAppFromAsar off) and a warning is shown when the game
  validates its archive. `package.nw` builds are reported as packed. A loose `resources/app` with its own `tyrano/`
  and `data/scenario/` is used before `app.asar` (Electron loads it first). English patches that ship a loose
  `resources/app` shim serving `resources/app/override/<path>` in place of the archive's file: the override copies are
  what the game shows, so those files are read and written at `resources/app/override/<path>` (detail `override`);
  only text still in Japanese is listed. Checked on a real English-patched release: 44 of 67 scenarios overridden,
  0 texts left (was 5,855 read from the Japanese archive).
* Files: `data/scenario/**/*.ks` and plugins' `init.ks` (not the `_SAMPLE` files plugins ship). Files inside the
  archive use project paths `app.asar/<path>`; `prepare_copy` writes them into a rebuilt `resources/app.asar`
  (unchanged files streamed, sizes/offsets and SHA-256 integrity blocks updated) and removes the staged folder.
* Units, one per line (a written file has exactly the original lines, since saves store line numbers): text lines
  with their inline tags masked (grammar `tyrano`: a tag is `[…]` with quotes respected, or up to the next `]` when a
  game left a quote unbalanced); `#name` speakers unless the name is a `[chara_new name=…]` id or `&` expression;
  `[glink text]`, `ptext`/`mtext`, dialog labels, `[chara_new jname]`, button hints, `*label|save title`. Values that
  start with `&` are expressions. Comments, `/* */`, `[iscript]` and `[html]` blocks are skipped (Japanese in scripts
  is listed as not translated). English that would start with `; * # @` gets a zero-width space so it stays text.
* Checked on a real Electron TyranoBuilder game: 316 texts, the English copy (rebuilt 1 GB archive) starts and shows
  its title screen. Tests: `tests/test_tyrano.py`; `GAMETL_TYRANO_GAMES=<folder>` runs real games read-only.

## KiriKiri 2 / KiriKiri Z with KAG (tier 2)

Code: `engine/src/adapters/kirikiri/` — `xp3.py` (GameTL's own XP3 reader/writer: plain or cushion header, zlib or stored
index, `File`/`info`/`segm`/`adlr` chunks, zlib segments), `__init__.py` (adapter; scenario lines through `tyrano.ks`,
since KAG and TyranoScript share `[tag]`, `@tag`, `*label|title`, `;` and `[iscript]`).

* Detection: `data.xp3` (XP3 magic) or `data/startup.tjs`. Encrypted entries (flag in `info`) or a scenario that doesn't
  read as text → recognised, confidence 0.3. A warning when the game's `Initialize.tjs` has no `"patch" + i` loop and
  GameTL's archive would be `patch2.xp3` or later.
* Which copy the game uses: KAG finds storages by file name. `data.xp3` (all folders, its autopaths) is lowest, then
  other archives, then `patch.xp3`, `patch2.xp3`… while numbered without a gap (only their top folder is searched);
  a later one wins. Baseline paths are `<archive>/<path inside>` (`patch.xp3/first.ks`).
* Text files: UTF-16LE or UTF-8 with a BOM, UTF-8 without one, else Shift-JIS; `FE FE` scrambled text is listed as
  unsupported. Written files are always UTF-16LE with a BOM.
* Units, one per line (same number of lines as the original): text lines with inline tags masked (grammar `tyrano`);
  `name`/`text`/`hint`/`caption`/`title` values of any tag, also Japanese-named macros (`[名前欄 * name=店長]` → speaker),
  except `[macro name]` (an id), `[ruby text]` (a reading), `&`/`%` expressions and values that name a game file;
  `*label|save title`. English that would start with `; * @` gets the full-width character (`＊Sigh*`).
* Apply: the translated scenarios at the top of a new `patchN.xp3` (the first free number, or GameTL's own archive,
  recognised by `GameTL_English.txt` inside it and never read as the original). Validation reads the archive back
  (line counts, command lines). Japanese strings in `[iscript]` blocks and `.tjs` files are listed as not translated.
* In-game tools (`tools_tjs.py`, Play page switch): KAG3's `Initialize.tjs` runs `AfterInit2.tjs` from the program's
  folder once the window exists, so the tools are that one loose file in the English copy (UTF-16, marked; a game's own
  `AfterInit2.tjs` is never replaced; refused when `Initialize.tjs` has no such hook). F8 panel on a layer above
  everything (`absolute` 2000000000), keys through `kag.keyDownHook`, wheel through `kag.onMouseWheel`. Main: skip
  unread text (`getCurrentRead` → true), instant text (`setUserSpeed` → speed 0), auto mode, fast-forward
  (`skipToStop2`), stop, quick save/load (slot 990); Flags `f` and System flags `sf` (read marks `trail_*` hidden;
  click → `System.inputString`, numbers stay numbers); Jump: every label of files with text lines (written into the
  script by GameTL) → `kag.process(file, label)` after stopping skip/auto/transitions. Save backups: `savedata/`.
* Checked on a real Kagura Games release (English, with two Japanese endings): 983 texts; the game loads a
  `patch2.xp3` written by GameTL (its `first.ks` replaced the game's). The tools ran inside the real engine (Game
  Porting Toolkit Wine; it crashes ~20 s after start with or without GameTL, Wine Staging earlier): every tab, jump to
  Chapter 1, quick save; checked with the engine's own screenshots (`Layer.piledCopy` + `saveLayerImage`). Tests: `tests/test_kirikiri.py`;
  `GAMETL_KIRIKIRI_GAMES=<folder>` runs real games read-only.

## YU-RIS with ERIS (tier 2)

Code: `engine/src/adapters/yuris/` — `ypf.py` (GameTL's own `.ypf` reader/writer), `ybn.py` (compiled scripts: command
table, YSTB scripts, expression tokens, script list), `files.py` (which copy the engine uses, where the English goes),
`images.py` (interface pictures), `__init__.py` (adapter). Checked on a real YU-RIS 0.466 game: all 119 scripts write
back byte-identically.

* Which copy the game uses (`files.py`, from the engine's start-up code: it walks `"."` with sub-folders, opens every
  `.ypf`, then mounts `update1.ypf` … `update9.ypf` in order): a file in an update archive wins. Checked in the real
  game: a changed `ysbin/yscfg.ybn` in `pac/update1.ypf` gave the window its new caption. Files are named by their
  engine name (`ysbin/yst00001.ybn`, `cgsys/config/back_text.png`), wherever they are packed.
* English: one new archive next to `ysbin.ypf`, the number after the game's own update archives (`pac/update1.ypf`
  for most games), marked by `gametl\english.txt` inside so it is never read as the original. It holds the changed
  scripts and redrawn pictures; the game's archives are never changed. All nine numbers taken → error.

* Archive (versions ≤ 478): 32-byte header (`YPF\0`, version, count, end of index); entries (sorted by hash) hold
  the CRC-32 of the Shift-JIS name, the name length (inverted; ten lengths swapped in pairs, `ypf._PAIRS`, learned
  from every name of the real game and checked by the CRC), the inverted name, type, zlib flag, sizes, a 32-bit offset
  and the Adler-32 of the stored bytes. 0.479+ (64-bit offsets, other hashes) is recognised, not read.
* Scripts (`ysbin/ystNNNNN.ybn`, YSTB): instructions (opcode, argument count, 2 bytes), 12-byte arguments (id, type,
  size, offset), resources and line numbers, each section XOR-ed with one 4-byte key (`D3 6F AC 96`, or derived from
  the line numbers and argument ids). `ysc.ybn` names commands and arguments; `yst_list.ybn` names the source files.
  Resources are in argument order. `IF`/`ELSE`/`LOOP` arguments of type 0 are jumps: size = target instruction,
  offset = where that instruction's resources start (0, or the next instruction's start, when unused); `ybn.Script.write`
  recomputes them. Instructions never change, so labels (`ysl.ybn`), saves and read marks (`RETURNCODE n`) stay valid.
* Story text (ERIS): `WORD` lines joined by `_` commands printing `$c[239] + $c[240]` = the control code `EF F0` (line
  break; `EF F3` waits for a click), ended by `RETURNCODE`. ERIS takes a leading name key + mark (`り「`, `と　`; marks
  from `es.CHAR.NAME.MARK.SET`, keys from `es.CHAR.NAME(key, shown name, name picture…)`) as the speaker, removes the
  key and shows the mark. A unit is one run `WORD (_ WORD)*`; the source leaves out key, mark and the closing bracket,
  the speaker is the shown name or the name picture's romaji (`rihoname` → Riho). A run split by a click wait or a voice
  command is two units. `≪base／reading≫` ruby is reduced to the base. Grammar `yuris`: the gaiji marks `＃` `＠`
  (drawn as a picture, e.g. a heart).
* Layout: ERIS lays text out itself character by character (half the font size + spacing for a one-byte character, the
  font size + spacing for a two-byte one: 20 / 39 px at the 38 px "LL" font) and breaks at the box edge (1412 px,
  4 lines) without looking at words. English is wrapped by GameTL to that width; line k goes into WORD k, extra lines
  are joined into the last WORD with `EF F0`, unused WORDs become empty and their line break prints `""`. More than
  four lines is reported as layout info.
* Font: every one-byte character gets half a cell whatever its shape, so a font with letters of their own widths
  (Yu Gothic, Meiryo, or what Windows substitutes when the default `ＭＳ 明朝` isn't installed) reads "wor k, j ob,
  corre". The English uses MS Gothic, whose one-byte letters are drawn for half a cell: the default font variable
  (`LET $def = "ＭＳ 明朝"`, `eris`'s main definitions) gets `MS Gothic`, and every `FONT NAME=` of it or of a variable
  copied from it (the player's Config setting, `es_text.yst`) is set to `MS Gothic` too, so an earlier Config choice
  doesn't bring the gaps back. The English name, because the engine asks Windows with ANSI bytes: on a
  PC whose code page isn't Japanese (or is UTF-8) `ＭＳ ゴシック` isn't understood and Windows gives MS PGothic, whose
  letters have their own widths. Fonts named outright (the Config font list's previews) are kept.
* Engine option `unlock_gallery` (off by default): the Extra menu shows every CG, scene replay, movie and song as seen.
  ERIS keeps one saved list per kind and sets an entry in `es.CGMODE.CG.FLAG.SET` / `es.RPMODE.CG.FLAG.SET` /
  `es.MVMODE.CG.FLAG.SET` / `es.BGMMODE.FLAG.SET`. The label list (`ysl.ybn`) says where those are; the list each one
  sets to 1 is a seen list, and every read of it, wherever it is, gets `1 R >` (`> -1`) appended, which is 1 for seen
  and unseen alike. Writes are untouched, so the saves still hold only what was really seen, and deleting the update
  archive brings the locks back. Switched on in the window's ⋯ menu → Game Options.
* Other text: `ES.SEL.SET` choices, `es.CHAR.NAME` shown names (`【店員】` keeps its brackets), `es.DATE.WEEK.SET`,
  `DIALOG` / `es.DIALOG*.SET`, `MENU` names; backlog labels (`es.LOG.WRITE`, `es.MakeLog`) and config sample text go to
  "Needs a decision". Error and debug messages (`es._mes`, `es.DBG.*`), button ids and file names are never touched.
  English is stored as Shift-JIS (close replacements for other characters; `\` becomes `＼`, a quote that would end the
  literal becomes `”`/`’`).
* Pictures (`images.py`): everything under `cgsys/` (ERIS's interface: title, settings, confirm dialogs, menu, choice
  buttons, name plates first; save/load, backlog, gallery, message window next) except debug screens, digits, gaiji
  hearts and animated icons; `cg/` (events, backgrounds, characters, animation frames) isn't listed. Edited with the
  RPG Maker picture tools and written into the update archive under the same name and format.
* Not yet: the window title (`yscfg.ybn`); the Config font list still offers other fonts, but the message text stays in
  MS Gothic. Tests: `tests/test_yuris.py` with `tests/fixtures/yuris_builder.py`;
  `GAMETL_YURIS_GAME=<folder>` runs a real game read-only.

## RPG Maker XP / VX / VX Ace (tier 2)

Code: `engine/src/adapters/rgss/` — `marshal.py` (Ruby Marshal 4.8 reader/writer: symbol/object links recomputed the way
Ruby does, floats and `_dump` data kept raw; all 313 data files of a real VX Ace game dump back byte-identically),
`archive.py` (RGSSAD v1 `Game.rgssad`/`.rgss2a` and v3 `Game.rgss3a`; the `key*7+3` XOR stream is vectorised with numpy,
1,500 files in ~3 s), `__init__.py` (adapter).

* Detection: `Game.ini` `Library=…RGSS<n>…` (or the data/archive extension). Baseline files come out of the archive
  through `EngineAdapter.baseline_bytes` (used by `Project.create` when a file isn't a plain file).
* Units: a Show Text (101) and its 401 lines are one message (XP keeps the first line in the 101); a speaker line
  (【Name】, or a short name followed by 「…) is its own unit. English is wrapped to the box width measured from the
  game's own lines (with/without a face); longer English gets extra 401 lines, and past four lines another 101 with the
  same face. Choices (102), scrolling text (105/405), name/nickname changes (320/324), database names / nicknames /
  descriptions / battle messages, System terms (`@terms`/`@words`, game title, currency, element/skill/weapon/armor
  types; switch and variable names are editor-only), map display names. A text whose Japanese is only inside codes or
  tags (`<HP吸収発動率:50>`, read by scripts) is skipped. Comments, script calls (355/655), notes, file names and sounds
  are never touched. Ruby scripts (`Scripts.*`, zlib) are checked for Japanese and listed as not translated yet.
* English copy (`prepare_copy`): the archive is unpacked into the copy (files the patch installed are kept) and
  removed, and save files (`SaveNN.*`) are removed from the copy. Checked on a real VX Ace game: the copy starts and
  shows its title screen from the plain files.
* In-game tools (VX Ace only, `tools_rb.py`): the Play page switch adds one Ruby script, `GameTL_Tools`, to the copy's
  `Data/Scripts.rvdata2` just before `Main` (the script with `rgss_main`), so it hooks the game's classes after the
  game's own scripts; off takes it out and gives the file back byte for byte, Export as .zip leaves it out. F8 opens a
  window over the current screen (the game waits): Main, Battle, Party, Items, Weapons, Armor, Switches, Variables,
  Maps, Events, Fixes (Menus are part of Main); F6 speed ×1–×5 (Graphics.update skips drawing n−1 of n frames), Ctrl held = ×4. Battle
  win/escape/lose run from `Scene_Base#update_basic` after the window closes (`BattleManager.judge_win_loss`,
  `process_abort`, `process_defeat`); an enemy that can't die is hidden. Every hook (`GameTL.hook`) skips a method the
  game doesn't have. Plain ASCII Ruby for RGSS3's Ruby 1.9 and mkxp-z's Ruby 3.
* Tests: `tests/test_rgss.py` with `tests/fixtures/rgss_builder.py` (own Marshal writer and archive packer);
  `GAMETL_RGSS_GAMES=<folder>;<folder>` runs real games read-only.

## Unity (tier 2)

Code: `engine/src/adapters/unity/` — `assets.py` (UnityPy scan/write, raw label strings, bundle CRC, catalog patch),
`rules.py` (what is text and how it is cut into units), `lcscript.py` (plain-text story scripts), `__init__.py`
(adapter; also Unity source projects).

* Detection: `UnityPlayer.dll` + `<Game>_Data`, or (Unity 2017.1 and older, where the engine is the exe itself)
  `<Game>.exe` + `<Game>_Data` holding `globalgamemanagers`/`mainData`/`data.unity3d`; version from
  `globalgamemanagers` (incl. `5.x` and `6000.x`), Mono/IL2CPP, Addressables catalog (`StreamingAssets/aa/catalog.bin`).
* Scan: `level*`, `*.assets`, `data.unity3d` (compressed builds pack the scenes into it) and
  `StreamingAssets/**/*.bundle`. Every MonoBehaviour whose bytes hold Japanese is read
  with its type tree; scene files usually have stripped type trees, so a script's tree is borrowed from a bundle that
  has the same script (same script id). Stripped TextMeshPro/UI Text labels are read from the raw bytes (first
  length-prefixed string with Japanese = `m_text`). Results are cached in `<project>/unity_texts.json`.
* Base64 text with language slots: some games keep every text Base64-encoded (UTF-8) in one field per language and
  fill the untranslated languages with the Japanese plus a tag (`English` = `おはよう(e)`, `(CT)`, `(CS)`); a player
  with the game set to English sees `おはよう(e)`. The Japanese is the unit (shown text); the English is written into
  the Japanese and the `(e)` field, the Chinese fields stay. Stripped objects without any type tree (the game's
  `Master` table in `data.unity3d`) are read raw (length-prefixed Base64 strings). Such a table keeps all its shown
  text in language fields, so its plain Japanese fields (frame/animation names, labels, speaker keys) and any field
  elsewhere equal to one of those names or one of its words (the game builds `手コキ 私服 羞恥 待機` from pieces) are
  lookup keys and never listed. Raw edits change string lengths, so read-back follows the moved places through the
  original file (`assets.raw_moves`).
* Units: command scripts (`command: [{bcType, args}]`, "bes" scripts): one-argument commands are story
  lines, `@sel`/`@sel2` argument 1 is a comma-separated choice list (one unit per choice; a comma in English
  becomes `，`), `@func textmask` argument 2 is an ending title; `@ld/@jp/@add` names are identifiers and never
  listed. Labels → UI. Placeholder text (`あいうえお…`, `あああ`) the game overwrites is skipped. Other fields with
  Japanese → "Needs a decision" unless they look like identifiers (`item_地図`). uid = `<file>[:cab]#<path id>/<field
  path>[/<choice>]`; locator = `[cab, path_id, field path, source value, choice index, borrowed tree]` plus
  `{"enc": "b64", "also": [[English slot path, its stored value]]}` for Base64 text.
* Text scripts (some older games, Unity 5.6, tk2d text): the story is plain-text TextAssets
  (`Resources/event/**`, named from the ResourceManager) in `resources.assets`, found by having `*labels` and
  `@commands`. The game's reader (decompiled): split on `\n`, `\s*#.*$` cut from every line, `*` = label, macros and
  `%var%`/`$1` replaced in every line, then split on ASCII spaces; a first word with `@` is a command, else the line is
  shown as is. Units: message lines (indent and trailing `~` kept outside the unit), `@seln a,b` and `@sel
  label:target:cond:cond,…` choices, `@ld var value` values with Japanese (shown through `%var%`: ending titles,
  weapon names, extras pages). uid = `<file>#<path id>/@text/L<line>[.<choice>]`; locator =
  `{"script": [cab, path_id], "line", "part", "slot", "old": original line}`; the whole TextAsset is one edit
  (field path `["@text"]`), every changed line must still equal `old`.
  Line breaks: the game breaks by count (`TextUtil.ParseMessage`: ASCII 1, others 2, `^n`/`~` 0; break before a
  character when count ≥ width unless it is `。、？」】』`; a `「`/`（` line continues indented by 2). English lines are
  padded with spaces at line ends (`lcscript.pad`, lines kept one short so a padded line ends in a space) so the
  break lands between words; the width comes from the scene's `BuiMessageScroll` (main window 38, extras window 128;
  `@frame message <name>` switches). `@ld` values are padded for where the script first shows them (else the ending
  screen: indent 2 in the main window). Arguments can't hold a space: English spaces there are `\r`, which the font
  draws as a space (same glyph and advance; U+00A0 has advance 0); a comma in a choice becomes `;` (the font has no
  `，`, and `¸` isn't drawn), `:` in `@sel` → `：`. The font (ASCII + Latin-1) lacks curly quotes and dashes:
  `game_text` swaps them, drops quotes a model wrapped around a whole narration line, turns leaked `⟦…⟧` placeholder brackets into `【…】`, `#` → `＃`, a stray `%` → `％`, a leading `*`/`@` → full width, `|` (a line break) only kept
  when the source had one. Grammar `lcscript`: `%var%`, `$1`, `^1`, `|`.
* Table TextAssets (`unitytable.rs`; "Teaching Maid"-style games, scenario system "Ubano"): comma-separated tables in
  `resources.assets`, found by name (`UbanoADV - *`, `Ubano - ActionData|BadStatas|SkillSyoriData|Comment|Magic|CharaData`).
  The game splits each line on `,`, so English may not hold an ASCII comma (written `，`). Only shown columns are units:
  ADV rows of Kind 1/3/4/5/6 → column 13 (story line), Kind 9 `@choice Text goto:…` and `@input v summary:Text …` (text
  written in quotes when it has spaces); other tables per column (action names/messages/heroine lines, status and skill
  names and captions, comments, Magic classes 1/2/3/5/6/7). Event names, outfit/expression/music names and
  `ClothRoomList`/`FaceList`/`ModList`/`EventList`/`Onkyo` stay Japanese (the game looks things up by them).
  uid `<file>#<id>/@text/L<line>.c<column>[@]`; locator is script-shaped plus `"table": true`; the whole TextAsset is one edit.
* Pictures (`images.py`): every Texture2D in the scanned files and every TextAsset holding PNG/JPEG bytes (older
  some games load `Resources/pic/*` that way: title screen, event pictures). Path `<asset file>/<name>.png`
  (TextAssets by their resource path, `~<path id>` when a name repeats in one file). Candidates: `title|logo` →
  title screen (1); UI-ish names or big textures outside bundles → game screen picture (2; this game's frame `bg02`
  holds the title and the status labels); TextAsset pictures → event picture (4); bundle textures (4). Fonts, fades,
  cursors and pictures under 24 px are left out. Edits are written with the text edits of the same file: a texture
  becomes RGBA32 inline (its `.resS` pixels are no longer used; other textures keep theirs), a TextAsset picture is
  re-encoded in its own format. Validation reads each edited picture back at its original size.
* Grammar `unity`: TextMeshPro tags (`<style="x">`, `<sprite={v}>`, `<#fff>`), `{variables}`, and a `~` at the end
  of a script line (waits for a click). A `~` the English adds ("Ahh~") becomes `～` when written.
* Apply: edited copies of the changed files in the work tree (bundles saved LZ4); the value at each place must still
  be the scanned source. Addressables checks each bundle against the CRC-32 of its uncompressed content stored in
  `catalog.bin`: the old value is replaced with the new one where it occurs exactly once (`catalog.json` of older
  Addressables is not updated yet → error). Validation reads every written string back and checks the new CRCs.
* Saves are game-specific (this game: `<Game>_Data/system.dat`, so the English copy has its own). No save backups.
* Real game: `GAMETL_UNITY_GAME=<folder> uv run pytest tests/test_unity.py`.
* Source projects: read-only String Table extraction; export XLIFF/CSV for Unity Localization's importer.

## Godot 3 / 4 (tier 2)

Code: `engine/src/adapters/godot.rs` (game type), `gdpck.rs` (pack), `gdscript.rs` (scripts), `gddata.rs` (tables, JSON),
`gdres.rs` (scenes and resources).

* Detection: a `.pck` beside the program (same name preferred), a program with the pack appended (ends with the pack's
  size + `GDPC`; Windows programs also have a `pck` section). Version from
  the pack header. Pack formats 1 (Godot 3), 2 (4.0–4.3), 3 (4.4–4.6) and 4 (4.7, same layout as 3). Encrypted packs
  are recognised and refused (confidence 0.3). A `data_*` folder = C# game (warned: text in its code can't change).
* Baseline: files inside the pack as `<pack>/<path>` (`Game.pck/scripts/Title.gdc`), only scripts and data files
  with Japanese, outside test/backup/add-on folders and files named `test_`, `debug_`, `tmp_`, `*_validator`…
* Scripts: compiled `.gdc` (Godot 4.3+: header, then — Zstandard-packed when the size field isn't 0 — identifier,
  constant, line and column tables and the token stream; Godot 3: the same without packing, tokens not read) and
  source `.gd`. Each distinct string is one constant, so a translation replaces one constant and the rest stays byte
  for byte (repacked with Zstandard when it was packed). The tokens around each use decide what is a name: dictionary
  key or `match` pattern, `==`/`!=`/`in`, index, `$path`, first argument of `get/has/find/contains/load/get_node/
  emit_signal/play…`, StringName/NodePath, file paths. A string used as a name anywhere in the game waits for a
  decision everywhere. Strings only passed to `print`/`push_error`/`assert` or the game's own `_log_*`/`info()` are
  not listed. Godot 3 compiled strings all wait for a decision. uid `<file>#s<n>`, locator `{"lit": n}`.
* Tables (`.tsv`, `.csv`): header = first non-`#` line. Columns marked with a language (`text_ja`, `テキスト(JP)`,
  `ja`): the Japanese column is text; with a matching English column (`text_en`) only rows whose English is empty are
  units and the English is written there (the game's own English stays; the player picks English in the game),
  otherwise the Japanese cell is replaced. Without language columns: `name`/`description`/`テキスト`… columns are
  text, others (and `note`/`備考`) wait for a decision; in a game that has language tables, every other table waits
  for a decision. `
` in a cell is a line break. uid `<file>#r<row>c<col>`, locator `{"row", "col", "to"}`.
* Scenes and resources (`gdres.rs`): binary `.scn`/`.res` (`RSRC`; `RSCC` block-compressed with zlib or Zstandard is
  read and written back uncompressed) and text `.tscn`/`.tres`. An exported game keeps them in
  `.godot/exported/<hash>/export-<hash>-<name>.scn`. A scene's `_bundled` dictionary has every node property value in
  `variants` and, in `nodes` (per node: parent, owner, type, name, instance, property count, (name, value) pairs,
  group count, groups), which property uses which value, so each string is known as e.g. `title: quit_confirm.text`.
  `text`, `tooltip_text`, `placeholder_text`, `title`, `suffix`… and text-like names are shown text; other properties
  wait for a decision; shader `code`, paths and animation names are skipped. A string is replaced in place and the
  internal resources' offsets after it move; a file is only read when every resource ends where the next begins.
  uid `<file>#t<n>`, locator `{"t": n}`. A game set to its own English may replace these labels when it starts.
* JSON string values (never keys) and `.txt` lines (wait for a decision) are read too.
* Writing: the whole pack is written anew (same format, files in the same order, md5s of changed files updated; a
  program keeps its program part and gets its `pck` section size set) into `work/<pack>`. Godot doesn't check the
  md5s or the scripts' sizes.
* Pictures (`gdtex.rs`): an imported texture (`.godot/imported/<name>-<md5>.ctex`, Godot 3 `.import/….stex`) is a
  header and the picture as a PNG or lossless WebP file; the file is found by its signature near the start and checked
  against the size field in front of it. Textures compressed for the graphics card (Basis, S3TC…) have no such file
  and are not listed. Plain PNG/JPEG files in the pack are listed too. Title/menu names → priority 1/2; icons,
  splash screens and pictures under 24 px are left out. An edited picture is written as a PNG into the same texture
  (mipmaps dropped, the Godot 4 data format set to PNG; a Godot 3 WebP texture can't be written) and the pack is
  rebuilt with it. The texture layout is written from the engine's source as remembered, not yet checked on a real
  game's pack: look at the Pictures page and the English copy of a Godot game before relying on it.
* Not read yet (listed as unsupported with counts): `.translation` files, Dialogic timelines, encrypted scripts
  (`.gde`).
* Checked on: a Godot 4.7 game with a separate pack and all its text in compiled scripts (English shows on the title
  screen), a 4.6 game with the pack inside the program and TSV tables that have their own English (the rebuilt
  program starts without errors), a 4.5 Korean game (detected only).
