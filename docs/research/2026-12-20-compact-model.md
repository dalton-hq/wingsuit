# A smaller local model for Wingsuit

In the packaged Mac app, choose **Qwen 2B (experimental)** in Setup or Settings → Models. Click **Download**, or **Use model** if it's installed. Wingsuit checks the model is available before switching both local jobs together. Canceling the download leaves your previous model selected. You can switch back in Settings without downloading it again.

The smaller download trades off some accuracy. For everyday work, keep the suggested Qwen 4B or 9B. The picker appears only when both local jobs use the same supported preset on the default Ollama server. It leaves separate models, custom servers and cloud setups alone.

## What we measured

On a 16 GB M2 Pro with Wingsuit's Ollama 0.40.25, the [specific 2B quantization](https://ollama.com/library/qwen3.5:2b-q4_K_M) saved **2.03 GB (51%)** compared with the local 4B model. The plain `2b` tag can select a different build. These are decimal model sizes reported by Ollama, including vision, before any reuse of cached layers. The app and its updates ship separately.

| Model | Bytes | Next steps, each of two runs | Screenshot questions |
| --- | ---: | ---: | ---: |
| `qwen3.5:2b-q4_K_M` · `1e2d21a4f03a` | 1,945,781,358 | 3/5 | 4/4 |
| `qwen3.5:4b` · `3b6225ff0711` | 3,973,456,016 | 4/5 | 4/4 |

Both models picked New Note, read the invoice total and scrolled down. Both missed the switch from Mail to Notes. The smaller model also proposed two edits when asked to type an exact draft and leave it unsent. The four one-word vision answers came from two UI images in this repository. These small checks don't establish general accuracy.

In the longer simulated Notes task, both models appended the grocery list to an existing note. The 2B model repeated the write until the 40-turn limit. With the new local check, both stopped before writing a second copy. The **first write was still wrong**, so the task failed and its follow-up invoice check didn't run. The separate Mac information test passed on 4B. The 2B model got the macOS version right but asked for the memory amount already supplied.

## Repeat the comparison

Use a loopback Ollama server on port 11434 with the models already installed. These opt-in runs use synthetic windows and repository images. They don't operate the desktop or change your saved preferences. Run each command for both tags.

```sh
model='qwen3.5:2b-q4_K_M'
python3 -B scripts/bench_local_models.py --live --modes local local vision --model "$model"
WINGSUIT_EVAL_LOCAL_PLAN="$model" cargo test -p wingsuit-pilot --test drive live_local_ -- --ignored --nocapture --test-threads=1
```
