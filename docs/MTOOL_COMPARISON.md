# GameTL Studio and MTool

## Feature checklist

How this list was made (2026-10-19): MTool's installed files were inspected **read-only** with REA (Reverse Engineer
Anything) and plain file reading. Its program code ships encrypted (`www/data/*`, `mtool-runtime`, `vfs-runtime`)
and was **not** decrypted or run. The feature list comes from what MTool ships in the open:

* its UI string table `www/rawres/LangTL.json` (1,405 strings per language; keys such as `noclip`, `godMode`,
  `openEventMiniMap`, `nounOverrideBatchReplaceLabel`, `cacheAllMapData`),
* its hotkey settings `mvKeySetting.json` / `rgssKeySetting.json`,
* its engine helpers in `loaders/`, one per engine: `mzHook*.dll`, `RGSSHook*.dll`, `wolfHook*.dll`,
  `krkr*Hook*.dll`, `PythonHook*.dll` (Ren'Py), `GodotHook*.dll`, `SRPGHook.dll`, `AgtkHook.dll` (Pixel Game
  Maker MV), `kmyHook*.exe`, `BakinLauncher.exe`, `MonoJunkie*.dll`, `tjsjson*.dll`,
* REA string evidence from `mzHook.dll` ("Can't hook v8 Run/Call for microtask injection", `CreateProcessW` hooks):
  MTool works **inside the running game**; GameTL writes a separate, checked English copy.

Nothing of MTool is copied or required. Every GameTL feature below is GameTL's own code.

Legend: **Yes** (GameTL has it) · **New** (added with this checklist) · **Planned** · **No** (with the reason).
Engines are ordered by how often they appear in the user's MTool library (MV/MZ ≫ WOLF > VX Ace ≈ Tyrano).

### Translation

| MTool feature | GameTL |
|---|---|
| Machine translation of the whole game (server engines TrsNT, DeepSeek, Sugoi, ChatGPT…) | **Yes** — OpenRouter models you choose, chat or Batch, every line checked before it is written |
| Shared online translations of other users, server task queue | **No** — needs MTool's servers; GameTL keeps translations per project and imports MTool's `ManualTransFile.json` |
| Export text for an external translator / load a home-made translation file | **Yes** — MTool JSON, CSV/TSV, XLIFF, PO, GameTL JSON import and export |
| Noun/name unification ("Noun correction" editor, batch replace in translations) | **Yes** — glossary (CLI `gametl glossary`), Text page search and edit |
| Translation fixes with regular expressions ("MCenter" corrections, replacement log) | per-line edits with change history **Yes**; **New**: Find and Replace in Translations (plain, whole words, regular expressions, preview, history note) |
| Restore original text / delete translation data | **Yes** — Revert, Keep Original, Remove from Library (files too) |
| Translation log (date, count, engine) | **Yes** — costs and runs in the project report |
| Fix missing characters (change font), font size per engine | **Yes** for MV/MZ — font choice and auto-fit of long text (`GameTL_Presentation.js`) |
| Translation/map cache, "reload current scene" | **No** — runtime-only needs; the English copy is ready before you play |
| Text inside pictures | **Yes** — local text finding + crop-only AI redraw (MTool has no picture translation) |

### Engines

| Engine | MTool | GameTL |
|---|---|---|
| RPG Maker MV / MZ | runtime hook | **Yes** — full adapter |
| Unity | "never supported directly" | **Yes** — scenes, scripts, Addressables |
| Unreal Engine 4/5 | — | **Yes** — language pak |
| WOLF RPG Editor | runtime hook, data editor, cheats | **New**: 2.x / 3.x / 3.5; packed `Data.wolf` and WOLF Pro through an unpacked copy (UberWolf). In-game tools for WOLF **New**: F7 menu (walk through walls, walking speed, instant text, quick save/load, go to the game's own places); F6 game speed ×1–×5 **New** (Windows, 32-bit games: a GameTL helper runs the game's clock faster) |
| RPG Maker XP / VX / VX Ace (RGSS) | runtime hook, mkxp settings, RTP installer | **New**: loose `Data` or `Game.rgss*a`; F8 tools for VX Ace (speed, god mode, battle, party, items, switches, variables, teleport, fixes) **New**; text in Ruby scripts **Planned** |
| TyranoBuilder / TyranoScript | runtime hook | **New**: plain folder or Electron `app.asar`; `package.nw` builds **Planned** |
| KiriKiri 2/Z (KAG) | runtime hook | **New**: unencrypted `data.xp3` / `patch*.xp3` or `data` folder; English as a new `patchN.xp3`; F8 tools (skip unread, instant text, flags, jump, quick save) **New**; encrypted archives **Unsupported** |
| Ren'Py, Godot, SRPG Studio, Bakin, Pixel Game Maker MV, RPG Maker 2000/2003 | runtime hooks | **Planned**, lower priority (not in the user's library) |
| Web (browser) RPG Maker games | open by URL | **No** |

### In-game tools (RPG Maker MV/MZ; GameTL: the F8 panel in the English copy)

| MTool tool | GameTL |
|---|---|
| Hold to speed up, speed multiplier | F6 ×1–×5 **Yes** · hold Ctrl for ×2/×3/×5 **New** |
| Skip animations while fast-forwarding / always | **New** |
| Walk through walls, click to teleport, move speed | **Yes** |
| Always dash | **New** (also where the map forbids running) |
| Random encounters on/off | **Yes** |
| God mode (HP/MP), lock | **Yes** · TP too **New** |
| Win / lose / escape the battle | win **Yes** · lose, escape **New** |
| Enemy HP to 1 / 0, one-hit kill | 1 HP, always 1 HP, win **Yes** · one-hit kills **New** |
| Party recovery | **Yes** |
| Gold, items/weapons/armor, switches, variables, data lock | **Yes** · "owned only" item filter, item descriptions **New** |
| Actor editor (name, nickname, class, EXP, stats + bonus, states, skills, equipment) | levels **Yes** · everything else **New** |
| Scene manager (menu, save, load, status, equip, skill, item, options, debug, title) | **New** |
| Unlock equipment slots and greyed-out choices; formation lock; show followers | **New** |
| Event minimap: passability, events, you, click to go | **New** (redrawn on Refresh, not live) |
| Transfer points list (source, jump to target) | **New** |
| Event list, self switches, run an event, the running event and its commands | **New** |
| Common events (run) | **New** |
| Fix a stuck game: erase pictures, clear the current event, clear move routes, close windows, fade in | **New** |
| Fix resource errors / keep going after a crash | **New**, opt-in: skip missing pictures/sounds, skip a failing script command |
| BGM player | **New** |
| Developer console, window size, centre, full screen | **New** |
| Key settings for every tool | **Yes** |
| Unlock all recollections (gallery) | **No** — every gallery plugin is different; use Switches with lock |
| Mod scripts, key-recording script generator | **No** |
| Auto-save while playing | **New**: every 5/10/15 min on the map between events (MZ: the Autosave slot, MV: the last slot); saves are also backed up each time you press Play |
| Save backups: open, restore selected, back up now | **Yes** (Play page) |

### Library and launching

| MTool feature | GameTL |
|---|---|
| Game library, last launch, remove from library, open game location | **Yes** |
| Tags, filter (match any/all), sort, rename, cover pictures | **New** — cover pictures were already shown (title screen); choosing your own is new. A separate cover-grid view: **No** (the sidebar shows covers) |
| Remove games whose folder is gone | **New** — marked “Game folder not found”, removed in one go |
| Choose which EXE starts the game | **New** (Play page) |
| Warnings: read-only files, game in a temp folder, damaged file names, network (UNC) path | **New** (Overview); non-English path: **No** for MV/MZ/Unity/Unreal (they cope), with the engines that need it |
| Large-address-aware patch (“anti-crash”) for 32-bit games | **New** — “Use more memory” on the Play page, English copy only |
| Japanese locale emulation, fake system UI language | **New** — “Run in Japanese mode” in Launch settings (32-bit games) |
| DPI-unaware | **Planned** |
| Run an old MV game with a newer NW.js | **Planned** |
| RTP check/installer for XP/VX/VX Ace | **Planned** with the RGSS adapter |
| Report a problem (screenshots, AI assistant) | **Yes** — F12 "Report a problem" (local notes + screenshot) |

### Not planned

* Android / Winlator / ADB transfer / remote file manager, Joy-Con and virtual-pad mapping: GameTL is a Windows
  desktop app.
* MTool accounts, supporter keys, quotas, update channels, background themes: specific to MTool's service.
* Runtime injection (DLL hooks, `inject.exe`, "evade antivirus" padding): GameTL deliberately writes a separate,
  checked English copy and never changes the original game.

## Why MTool feels faster, and what GameTL does about it

Sources: MTool's installed UI strings (`www/rawres/LangTL.json`) and on-disk layout, inspected read-only; GameTL
measurements from translating reference game B (RPG Maker MV, 15.8k units) on 2026‑09‑30.

### How MTool gets its speed

| Mechanism | Evidence in MTool | Effect |
|---|---|---|
| **Shared translations** | “Load online translation data (click)”, “Public share / share limit”, supporter key needed when not shared publicly | A popular game may already be translated by another user: download instead of translate. |
| **Server-side task queue** | “Translation task queued”, “Task queue length”, quota consumed “only when the server takes the task from the queue and completes it”, “Compressing data for upload”, chunked upload | The whole extracted text is uploaded once; MTool's own servers translate it (engine `TrsNT`) and return `TrsData.bin`. No per-request round trips from your PC. |
| **Runtime hooking** | loaders `*Hook.dll`, `mzHook32.dll`, “Cache map data”, “Make translation cache” | Text is replaced while the game draws it. Nothing is rewritten on disk, so there is no apply/validate/patch step, and identifiers are never touched because only *displayed* strings are seen. |

### How GameTL compares (measured)

| | GameTL (chat mode, 8 workers) | GameTL (Batch) | MTool |
|---|---|---|---|
| Full game, 298k Japanese chars | **5.1 min** (≈58k chars/min), ≈ $0.15 | a 1-request probe job took ≈1.5 h to complete | minutes if queued/shared; instant if shared |
| Output | patched files + verified ZIP, playable without any tool | same | needs MTool running (runtime hook) |
| Safety | structure/controls/choices/assets/JS validated before patching | same | not applicable (runtime) |

Batch on OpenRouter is asynchronous (up to its completion window) and, for `deepseek/deepseek-v4.1-flash` today, its
listed input price is *higher* than normal chat. GameTL therefore shows both estimates and says so in the estimate.

### What GameTL already does to be fast

* Normal-chat mode with a worker pool (default 4), 40 items/request.
* Deduplication: identical text in the same context is translated once (6.7k unique segments for 13.4k units).
* Translation memory per project: re-runs, re-inventories and cache clears of other scopes reuse validated results.
* Failed chunks are split and retried only where they failed (270 of 6.7k segments needed a retry).

### Possible next steps (not implemented yet)

1. **Cross-game memory**: reuse validated translations of common UI terms/system text between projects.
2. **Import MTool's shared data**: GameTL already imports MTool `ManualTransFile.json`. If a user exports an
   existing MTool translation for the same game, GameTL can import it, validate every line, and translate only
   the gaps.
3. **Adaptive concurrency**: raise workers automatically while the provider returns no 429s.
4. **Priority ordering**: translate UI/system/choices first so the game is playable early while dialogue continues.

GameTL cannot (and does not try to) reuse MTool's servers, binaries or hooks.
