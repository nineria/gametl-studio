# Text models: how they were tested and ranked

The Translate dialog lists the models in `engine/src/settings.rs` (`TEXT_MODELS`). Each has stars, a speed and
whether Batch is offered. These come from the test below, not from a model's own claims. The dialog ranks the
models with these numbers and with what each would cost for the open game (OpenRouter's prices).

## The test (2026-11-26)

### The sample

A made-up RPG Maker MV game with 43 lines:
- 13 dialogue lines, each in its own message box as the editor makes them, with named speakers, `\N[1]`, `\C[n]`,
  `\V[n]` and `\I[n]` codes, a tsundere line, an old man's dialect, a shop price and a hint;
- choices, item names and descriptions, an actor profile, menu words, and battle messages with `%1`/`%2`/`%3`.

### How

- Every model got the same sample through GameTL's own `translate` command, with normal requests, a scratch library
  and the real OpenRouter. The engine included the fix that keeps word-showing codes (`%1`, `\N[1]`) in the text.
- Measured: the time for the whole sample, and how many lines passed GameTL's checks.
- Then the English was read side by side: meaning, names, who speaks to whom, tone, codes in the right place, and
  whether a line would look right in the game (`Rina: "…"`, not `Rina"…`).
- The stars weigh this sample most. An earlier run put all 13 dialogue lines in one long message box, which real
  games never have; it was used only as a second look.
- Batch: `probe` checked whether OpenRouter accepts a Batch job for the model. None of those jobs had finished when
  this was written, so "accepted" does not yet mean a Batch answer came back.
- Cost of the whole test, both runs and all probes: under $0.10.

### Results

| Model | Stars | Sample time | Batch | Notes |
|---|---|---|---|---|
| DeepSeek V4 Pro (default) | ★★★★★ | 9.8 s | no | natural; every code in exactly the right place |
| GPT-6.1 Terra | ★★★★★ | 11.3 s | accepted | natural; catches nuance ("might sell you") |
| DeepSeek V4.1 Flash | ★★★★☆ | 7.0 s | accepted | good, very cheap |
| Claude Haiku 5.5 | ★★★★☆ | 9.3 s | accepted | excellent prose, but wrote `Rina"…` without ": " on single-line messages and kept 【】 |
| GPT-6 Luna | ★★★★☆ | 7.8 s | accepted | good, cheap |
| GPT-5.4 Mini | ★★★★☆ | 7.6 s | only with your own OpenAI key | good |
| Kimi K3.1 Pro | ★★★★☆ | 12.6 s | accepted | good; a space before "!" in system messages; costly output |
| Tencent Hy4 | ★★★★☆ | 9.3 s | no | good; "Recovery Potion", odd capitals |
| Tencent Hy4 Flash | ★★★★☆ | 5.5 s | no | good, the cheapest and fastest |
| Qwen3.8 Flash | ★★★★☆ | 10.6 s | no | good; "Potion" for 回復薬 |
| Qwen3.7 Plus | ★★★★☆ | 21.6 s | accepted | good, slow |
| Qwen4 Max | ★★★☆☆ | 10.9 s | no | lively, but `Obtained %1 !`, "Level" twice, odd capitals |

### Left out

- **Kimi K3:** as good as K3.1 Pro, with output costing twice as much.
- **Qwen3.7 Flash:** still dropped a line and moved a colour code onto the wrong words.
- **Tencent Hy-MT2 30B:** good, but 58 s for the sample.
- **Mistral Large 4:** a provider error.
- **Refuse every request with reasoning off** (GameTL sends reasoning off; `CANT_TRANSLATE` lists the two that were
  offered before): Claude Opus 5.5, Claude Sonnet 5.5, GPT-6.2 Sol, Gemini 3.5 Flash Lite, Gemini 3.8 Flash, Gemini 4
  Carbon, Gemini 4 Hydrogen, Grok 4.7, GLM-5.3, GLM-5.3 Flash, MiniMax M3.1 Flash.

## Rankings (`settings::rankings`)

| Ranking | Rule |
|---|---|
| Best value | the cheapest model within one star of the best |
| Best quality | most stars, then cheaper |
| Cheapest | cheapest for this game, then more stars |
| Fastest | quickest on the sample |
| Cheapest with Batch | the models with Batch, cheapest Batch price first |

Each ranking's first model gets that ranking's badge in the list. Picking a ranking reorders the list and selects
its first model; the saved model stays selected until then.

To add a model, run the sample through it (one message box per line), read its English next to the others, and add
a `model(...)` line with what you measured.
