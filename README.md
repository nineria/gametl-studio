<p align="center">
  <img src="gpui_ui/assets/app-icon/app_icon_256.png" width="128" height="128" alt="GameTL Studio icon">
</p>

<h1 align="center">GameTL Studio</h1>

<p align="center">
  <b>Play Japanese and Chinese games in English.</b><br>
  Translate with OpenRouter, review and fix the result, check it, and play. For Windows 10/11.
</p>

<p align="center">
  <a href="#get-started">Get started</a> &middot;
  <a href="#supported-games">Supported games</a> &middot;
  <a href="#pictures-with-text">Pictures</a> &middot;
  <a href="#command-line">Command line</a> &middot;
  <a href="#build-from-source">Build from source</a>
</p>

---

## Get started

1. Download the Windows ZIP from the [Releases](../../releases) page, unzip it and run `GameTL Studio.exe`. The app is not
   code-signed, so Windows may warn you: choose **More info → Run anyway**.
2. Open **Settings** (Ctrl+, or the gear above your game list) → **Account** → **Change Key…** and paste your
   [OpenRouter](https://openrouter.ai) API key.
3. Drag `Game.exe`, the game folder or a `ManualTransFile.json` onto the window.
4. Press the big button on the **Overview** until it says Play: **Scan → Translate → Check → Play**.

> [!NOTE]
> Translating costs OpenRouter credit. GameTL shows what it found, and the estimate, before anything is sent.

> [!IMPORTANT]
> The English goes into the game's own folder by default. GameTL keeps every original file it replaces, so **Remove from
> Library** can put the Japanese back exactly. Player saves are never touched.

## What it does

| Feature | What you get |
| --- | --- |
| **Translate** | Fast normal requests (minutes per game) or optional Batch (can take hours; close the app and come back, nothing is sent twice) |
| **Review** | Search, filter and edit every line; find and replace with a preview; decide "translate or keep" for unsure lines |
| **Check** | Broken control codes, leftover Japanese, text too long for its window, changed file names |
| **Fit long English** | Lines too wide for their window are shrunk just enough, with no AI |
| **Pictures** | Redraw the Japanese inside images, sending only the boxed area |
| **Play** | Start the English game, back up saves, export a verified patch, add in-game tools |
| **Library** | Rename, tag, sort, set covers; warnings for games that moved or sit in risky folders |

## Supported games

| Engine | What is translated | Not supported |
| --- | --- | --- |
| **RPG Maker MV / MZ** (best supported) | Data, plugin settings and source, event scripts, plugin commands, encrypted images | |
| **RPG Maker XP / VX / VX Ace** | Messages, choices, database, system terms, map names | Text inside Ruby scripts |
| **Unity** | Scenes, script components, AssetBundles and Addressables | Text compiled into the game's code |
| **Unreal** (UE4.26+, UE5) | Localizable text and string tables | Encrypted packs, plain strings, text in textures |
| **Godot 3 / 4** | Scripts, TSV/CSV/JSON tables, scenes and resources | Encrypted packs, C# code |
| **TyranoScript / TyranoBuilder** | Scenario files, plain or inside `app.asar` | |
| **KiriKiri (KAG)** | Scenario files in `.xp3` archives or a `data` folder | Encrypted archives |
| **YU-RIS (ERIS)** | Story text, choices, names, interface pictures | Window title |
| **WOLF RPG Editor** | Messages, choices, text pictures, database | |
| **Translation files** | MTool `ManualTransFile.json`, CSV/TSV, XLIFF 1.2, gettext PO, GameTL JSON | |

Pictures with text are listed for some engines only. Details per engine: [docs/ADAPTERS.md](docs/ADAPTERS.md).

<details>
<summary><b>How each engine is handled</b></summary>

- **RPG Maker MV/MZ:** deployed JSON games, `www/` or flat layout, including nested plugin parameters.
- **RPG Maker XP/VX/VX Ace:** loose or archived data, read byte-exact. Longer English gets extra lines or a second
  message. The English copy has the archive unpacked into plain files.
- **Unity:** Mono or IL2CPP builds. The English goes into edited copies of the files, and the Addressables catalog gets
  the new bundle CRCs. Unity editor projects: only Localization String Tables are read, and nothing is written into them.
- **Unreal:** `.pak` v10–11 and IoStore, Oodle/zlib. The English goes into a separate `GameTL_English_P.pak`.
- **TyranoScript:** files keep their exact number of lines. Electron builds get a rebuilt `app.asar`.
- **KiriKiri:** the English goes into a new `patch2.xp3` (or the next free number) loaded over the game's archives.
- **YU-RIS:** everything goes into one new `pac/update1.ypf`; English is wrapped at word boundaries.
- **WOLF:** for packed (`Data.wolf`) or Pro-protected games, the Overview offers **Make a Readable Copy…** (uses the free
  UberWolf tool, downloaded once after you agree).

</details>

## Using the app

Your games are listed in the sidebar. **Overview** shows the next step, **Text** is for editing (changes save when you move to
another line, or Ctrl+S), **Pictures** for images; **Play Game** is on the Overview.

| Shortcut | Action |
| --- | --- |
| Ctrl+O | Add a game |
| Ctrl+1–3 | Switch pages |
| Ctrl+F | Search |
| Ctrl+, | Settings |
| Esc | Back to your games (narrow window) |
| F12 | Report a problem |

<details>
<summary><b>Translating and fixing text</b></summary>

- Lines the AI could not translate are offered as **Review Remaining Lines**: type the English, or select them
  (Ctrl/Shift-click) and choose **Leave Untranslated**.
- Speaker names in name-box codes (`\n<Name>`) are translated once and written into every box.
- **Fix Problems** on the Overview lists what the check found; double-click one to open its line.
- The ⋯ menu has **Game Options…** and **Export / Import Translations…**.
- Long text: the English copy includes `GameTL_Presentation.js`, which draws a too-wide line with a smaller font (down to
  55%). Turn it off per game with the `auto_fit` option in **Game Options…**.
- **Settings → English for new games** switches to a separate "(English)" copy that never changes the game you added.
  Older games with such a copy get **Use One Folder** on the Overview.

</details>

<details>
<summary><b>In-game tools</b> (Play page, off by default)</summary>

Added to the English game only. For RPG Maker MV/MZ, **F8** opens a panel:

| Tab | Tools |
| --- | --- |
| **Main** | Speed ×1–×5 (**F6**, hold **Ctrl**), walking speed, god mode, walk through walls, no random battles, teleport, gold, auto-save, window size, console |
| **Battle** | Win, lose or escape now, one-hit kills, skip animations |
| **Party** | Levels, recovery and a full character editor |
| **Items, Switches, Variables** | Search, edit and lock |
| **Maps** | Minimap, doors and transfers, go to any map |
| **Events** | Self switches, the running event, common events |
| **Menus** | Open any game screen, turn save/menu locks off |
| **Fixes** | Unstick a game; skip missing files and script errors |
| **Music** | Play any music track |
| **Keys** | A hotkey for every tool |

Saves are backed up each time you press **Play** (the last 30 are kept) and can be restored from the Play page.

</details>

<details>
<summary><b>Game library and Play page</b></summary>

- Right-click a game for **Rename…**, **Tags…** and cover choices. The list sorts by last played, name or date added, and
  filters by tag.
- **File → Remove Games Whose Folder Is Gone…** clears missing games (project data stays on disk).
- **Starts with → Change…** picks another program when a game has several.
- **Use more memory** lets a 32-bit game use up to 4 GB; only the English copy's program is changed.

</details>

## Pictures with text

**Pictures** → pick a picture → **Find text** (runs on your computer) or drag a box → **Redraw with AI**.

> [!IMPORTANT]
> Only the box and a 12 px margin are sent to the image model, never the whole picture. **Redraw Whole Picture…** is the
> exception, and asks you first.

- Only the pixels inside the box change; size and transparency are kept.
- The default model is `openai/gpt-5-image-mini` (about $0.045 and 45 s per crop). Pick another in **Settings → AI Models**.
- Finding text uses the bundled RapidOCR model and works offline.

<details>
<summary><b>Using another AI tool or an image editor</b></summary>

- **Export Pictures to Translate…** writes plain PNGs and `gametl-pictures.json`. Edit them, keep the file names, then
  **Import Translated Pictures…**; only changed files come back.
- **Translate with an AI Agent** creates an `agent-pictures` folder with the whole pictures, `AGENT TASK.md` and
  `pictures.json` (text found on your computer, with its position). The agent you hand it to sees the whole pictures.

</details>

## Command line

The same engine as the app, good for long jobs. `<project>` is a project id (see `gametl-engine library`), a project
folder or the game path.

```powershell
gametl-engine import "D:\Games\SomeGame\Game.exe"   # detect and scan, no API calls
gametl-engine estimate <project>                    # requests, tokens, cost
gametl-engine translate <project> --wait            # --mode chat|batch|auto
gametl-engine resume <project>                      # collect finished Batch jobs
gametl-engine review <project> --uncertain          # also --set UID TEXT, --restore, --keep, --select
gametl-engine apply <project>
gametl-engine validate <project>
gametl-engine build-patch <project>                 # refuses on validation errors
gametl-engine install-patch <zip> <game copy>       # backs up replaced files
gametl-engine export <project> ManualTransFile.json --format mtool --which untranslated
gametl-engine import-translations <project> file.json
gametl-engine images <project>                      # also image-detect, image-ai, image-mark
```

## Build from source

You need Rust, plus the MSVC toolchain and Windows SDK. Node.js is optional and enables
JavaScript syntax checks.

To run the app while developing, open **GameTL Studio (live).cmd**.

**Mac (Apple Silicon), in progress:** open **GameTL Studio (live).command** (needs Rust and Xcode). The window and
engine run and the API key is kept in the Keychain. RPG Maker MV/MZ games play
with [NW.js](https://nwjs.io) (the normal Mac build) copied to `~/Applications/RPG Maker Player/nwjs.app`. Not there
yet: playing other games, F12 screenshots and a packaged app.

To package the app, run `pwsh packaging/build_windows.ps1`. It writes `GameTL Studio (GPUI)/GameTL Studio.exe` and
`GameTL Studio (GPUI Windows).zip` into `dist/`.

```sh
cargo test --locked --manifest-path engine/Cargo.toml
cargo build --locked --release --manifest-path engine/Cargo.toml
cargo test --locked --manifest-path gpui_ui/Cargo.toml -- --include-ignored
```

## Where your data lives

The library folder is the packaged Windows app's own folder, else `%LOCALAPPDATA%\GameTL`. **Choose another library…** or
the `GAMETL_HOME` variable overrides it.

<details>
<summary><b>What's inside</b></summary>

```text
library.db                 your game list
game-libs/<engine>/<title> GameTL's copies of the games
logs/  cache/  tools/
projects/<game>/
  project.db               text, translations and history, Batch jobs, check results
  original/                the untouched game files (hard links)
  baseline/                read-only originals of the text files
  work/                    translated output
  patches/  reports/
```

</details>

## Privacy

- Your API key is kept in Windows Credential Manager, or read from `OPENROUTER_API_KEY`. It is
  never written to project files, logs, reports or patches.
- Text to translate is sent to OpenRouter. Pictures are sent only when you redraw them.
- Saves and secrets are never put in a patch.

## When is a game done?

| State | Meaning |
| --- | --- |
| **Static-complete** | The last check has no errors, nothing selected is untranslated, no unclassified Japanese, no unreviewed text pictures |
| **Playtest-complete** | Only you can set this (`gametl-engine playtest --complete`) |
| **Ready for offline play** | A verified patch was built from the checked output |

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [Game engines](docs/ADAPTERS.md)
- [Feature list](docs/FEATURES.md)
- [AI models](docs/MODELS.md)
- [Testing](docs/TESTING.md)
- [Roadmap](docs/ROADMAP.md)
- [MTool comparison](docs/MTOOL_COMPARISON.md)

## License

[MIT](LICENSE). Bundled work by others: [third-party notices](THIRD_PARTY_NOTICES.md).

Use GameTL Studio only on games you own, and follow each game's terms. Do not share a game's own files with others.
