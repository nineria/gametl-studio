# Roadmap and capability status

Legend: **Implemented** · **Partial** (works, with a stated limit) · **Planned** · **Unsupported** (reported, never claimed).
The same list is shown in the app under *Help → Engines, capabilities & roadmap* and in every report.

## Tier 1 — RPG Maker MV/MZ (implemented)
* Implemented: detection, baseline, inventory, Batch-first translation, resume, review, apply, validation, overflow
  audit, image-text editing with encryption, patch build/verify/install/re-import, playable copy, launch.
* Partial: MV 356 plugin commands (short arguments stay “needs review”); event comments 108/408 (uncertain unless
  enabled as an engine option); custom windows are audited by width *ratio* because their size is unknown.
* Implemented: crop-only AI redraw of image text (OpenRouter image models), cached and verified locally.
* Partial: image-text *detection* uses local Windows OCR and needs the Japanese OCR pack; image candidates are
  still chosen by reachability/role/file name, so a picture with text that is not flagged must be added by hand.
  The OCR read-back of AI-drawn text is advisory (stylised lettering is misread).
* Planned: per-plugin width metadata for custom windows; batch AI redraw of all detected boxes with a cost cap.
* Unsupported: packed NW.js builds where `data/` is not visible.

## Tier 2 — TyranoScript (implemented)
* Implemented: folder and Electron `app.asar` builds (see ADAPTERS.md).
* Planned: `package.nw` / program-embedded builds; text inside `[iscript]` and plugin JavaScript.

## Tier 2 — KiriKiri 2 / Z with KAG (implemented)
* Implemented: unencrypted XP3 archives or a `data` folder; scenario text written into a new `patchN.xp3` (see
  ADAPTERS.md).
* Planned: text in TJS scripts (`.tjs`, `[iscript]`); pictures inside archives. Unsupported: encrypted archives.

## Tier 2 — RPG Maker XP / VX / VX Ace (implemented)
* Implemented: loose `Data` or `Game.rgssad` / `.rgss2a` / `.rgss3a`; messages, choices, scrolling text, names,
  database, system terms, map names; English copy without the archive (see ADAPTERS.md).
* Planned: text in Ruby scripts (`Scripts.rvdata2`) and script calls; RTP check for games that need it.

## Tier 2 — interchange (implemented)
MTool dictionary JSON (auto-detected; identity pairs = untranslated; per-line keys rebuild whole messages), GameTL
JSON, CSV/TSV, XLIFF 1.2, PO; catalog files as stand-alone projects written back in the same format.

## Tier 3 — milestones
* WOLF RPG Editor: 2.x / 3.x / 3.5 implemented; packed and Pro-protected games through an unpacked copy made with
  UberWolf (see ADAPTERS.md). Next: the title in `Game.dat`.
* Unity source projects: String Table extraction (read-only) implemented; asset writing planned.
* Unity built games: implemented (see ADAPTERS.md). Next: a text-logging helper in the English copy (BepInEx plugin)
  so shown text and overflow can be checked without screenshots; text compiled into C#/IL2CPP stays unsupported.

## Translation models
* Implemented: twelve tested models with stars, speed and Batch support; the Translate dialog ranks them (Best value,
  Best quality, Cheapest, Fastest, Cheapest with Batch). How they were tested: `docs/MODELS.md`.
* Planned (user decision 2026-11-26, to be built later): **models that require reasoning.** GameTL sends every request
  with reasoning off, and eleven models refuse that ("Reasoning is mandatory for this endpoint and cannot be
  disabled"). They include every current top model: Claude Opus 5.5 and Sonnet 5.5, GPT-6.2 Sol, Gemini 4 Carbon and
  Hydrogen, Gemini 3.8 Flash, Grok 4.7, GLM-5.3. The plan:
  - send the lowest reasoning effort only to models that need it; detect the refusal once and remember it, rather
    than keeping a hand-made list;
  - run them through the `docs/MODELS.md` sample to measure stars, speed and the extra cost (reasoning tokens are
    paid output);
  - list them with that trade-off visible ("slower, costs more"), and drop them from `settings::CANT_TRANSLATE`.
  Until then they are not offered, and a saved one translates with the default model.

## Optional modules
* Game launch / game library: implemented.
* Gameplay changes: implemented as a separate, opt-in, reviewed list (never automatic; excluded from patches unless
  explicitly included).
* Save editing: not included. Saves are never read, copied into patches, or modified.
