# A smaller local model for Wingsuit

In the packaged Mac app, choose **Qwen 2B (experimental)** in Setup or Settings → Models. Click **Download**, or **Use model** if it's installed. Wingsuit checks the model is available before switching both local jobs together. Canceling the download leaves your previous model selected. You can switch back in Settings without downloading it again.

The smaller download trades off some accuracy. For everyday work, keep the suggested Qwen 4B or 9B. The picker appears only when both local jobs use the same supported preset on the default Ollama server. It leaves separate models, custom servers and cloud setups alone.

## Download size and original results

On a 16 GB M2 Pro with Wingsuit's Ollama 0.40.25, the [specific 2B quantization](https://ollama.com/library/qwen3.5:2b-q4_K_M) saved **2.03 GB (51%)** compared with the local 4B model. The plain `2b` tag can select a different build. These are decimal model sizes reported by Ollama, including vision, before any reuse of cached layers. The app and its updates ship separately.

| Model | Bytes | Next steps, each of two runs | Screenshot questions |
| --- | ---: | ---: | ---: |
| `qwen3.5:2b-q4_K_M` · `1e2d21a4f03a` | 1,945,781,358 | 3/5 | 4/4 |
| `qwen3.5:4b` · `3b6225ff0711` | 3,973,456,016 | 4/5 | 4/4 |

Both models picked New Note, read the invoice total and scrolled down. Both missed the switch from Mail to Notes. The smaller model also proposed two edits when asked to type an exact draft and leave it unsent. The four one-word vision answers came from two UI images in this repository. These small checks don't establish general accuracy.

In the original simulated Notes task, both models appended the grocery list to an existing note. The 2B model repeated the write until the 40-turn limit. A repeat check stopped both before writing a second copy. The first write still went into the wrong note, so the task failed and its follow-up invoice check didn't run. The 2B model got the macOS version right but asked for the memory amount already supplied.

## Improving the 2B planner

Wingsuit now gives this exact 2B preset shorter steps to follow when answering from the screen, switching apps and entering text. It includes the model sizes that fit the Mac according to Wingsuit’s memory check. The model download stays at **1,945,781,358 bytes**. The larger presets and cloud planners retain their original instructions.

We compared the original and revised instructions on the same 2B model, using the same text-only action schema, temperature zero and synthetic screens. The 12 additional cases were set aside during prompt development. We ran both versions twice, reversing the order on the second pass. Each pass gave the same scores.

| Correct next steps | Original instructions | Revised instructions |
| --- | ---: | ---: |
| Five original cases | 3/5 | 5/5 |
| Twelve additional cases | 5/12 | 8/12 |
| Overall | 8/17 | 13/17 |

The two original improvements were typing an exact draft once and switching to Notes. The additional gains were a message draft, reading a room number and opening Calendar. Calendar also appears in the prompt example. Four misses remain. The model targeted the wrong control for scrolling, claimed an edit it hadn't made, asked how to launch Voice Memos and proposed a click while answering a temperature question. These results measure single decisions on a small sample. They do not predict the success rate of complete tasks.

The revised prompt used 243 extra input tokens per case. Median response time across the 17 decisions went from 2.77 to 2.92 seconds in the first comparison and from 1.04 to 2.33 seconds in the second. Timing varied with local load. The four separate screenshot questions still passed.

### Complete tasks on simulated windows

The 2B planner now double-checks a proposed first write to an occupied native document when it can identify the body. This costs one extra local call within the existing retry limit. A new document needs a visible New control or listed command. An edit requires both plans to agree on a standalone write. The planner gets the field number when the only text field is a known blank document. These checks do not cover every layout, particularly web editors and windows with several document bodies.

With the actual 2B model, the Notes task opened a new note, typed the three items once and finished in three turns. The invoice follow-up reported $420.00. The two Mac questions each took one turn with no actions. The model reported macOS 26.5 and correctly said the simulated 16 GB Mac fell below Wingsuit’s memory budget for 9B. The original Mac test checked for the memory number alone, so we also read the recommendation.

## Repeat the comparison

Use a loopback Ollama server on port 11434 with the model already installed. These opt-in runs use synthetic windows and repository images. They don't operate the desktop or change your saved preferences. The Python comparison isolates the instructions. The Rust tests run the complete task loop, including the document check.

```sh
model='qwen3.5:2b-q4_K_M'
python3 -B scripts/bench_local_models.py --live --modes local transfer --model "$model" --original-prompt
python3 -B scripts/bench_local_models.py --live --modes local transfer vision --model "$model"
WINGSUIT_EVAL_LOCAL_PLAN="$model" cargo test -p wingsuit-pilot --test drive live_local_ -- --ignored --nocapture --test-threads=1
```
