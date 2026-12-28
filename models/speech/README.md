# Optional Kev speech router

## Always listening

On Apple silicon, `models/kev.sh` uses `speech_server.py` for the default local Kev 0.8B model. Wingsuit sends the usual quick questions. A second pass over just the transcript reuses Kev's loaded MLX model with a speech-specific pointer head. The dialogue classifier can veto an Always turn. It cannot promote a rejected turn, choose a target or change the speech category. The server can raise the reported risk level. The app still uses its existing action checks and confirmation rules.

This check uses no speaker identity or editor history. Explicit gestures and typed requests bypass the Always gate. Set `WINGSUIT_KEV_SPEECH=0` before starting Kev to disable it. The 4B model, custom checkpoints, non-MLX backends and custom model loading options use the upstream server. Restart any running Kev server to pick up changes.

The app runs Kev only while Always listening is on, because nothing else asks it. `slim.py` more than halves the memory of the 0.8B server, to about 1.5 GB, with the same answers at the same speed: the model's word table stays in its file and MLX keeps no spare buffers.

## Standalone context and draft experiments

The separate `entry.py` command tests full turn routing with trusted host events. It opens no microphone, reads no live window and never types or sends anything.

The standalone command uses an existing Kev 0.8B installation and cached weights. It checks the pinned adapter and tokenizer, then assembles a temporary checkpoint with the modified pointer head. Startup is offline. Keep the stock weights available for the regular server.

From the repository root, run the CPU tests in the optional Kev environment.

```sh
export PYTHONPATH="$HOME/Library/Application Support/Wingsuit/kev"
py="$PYTHONPATH/.venv/bin/python"
(cd models/speech && "$py" -B -m unittest discover -s tests -p test_runtime.py)
```

After building the optional Swift helper, the event router supports two modes.

```sh
"$py" -B models/speech/entry.py < events.jsonl
make -C shell speech-embed BUILD=build/download
"$py" -B models/speech/entry.py --natural --embed shell/build/download/speech-embed < events.jsonl
```

The first command uses the strict conversation filter. The experimental second mode may recover or suppress literal previews. It cannot create an assistant request. Missing sentence embeddings fall back to strict decisions. On 240 new synthetic audio turns in the standalone pilot it recovered five drafts and admitted one extra side remark, so it stays opt-in.

A minimal simulated hold in a writable composer looks like this.

```jsonl
{"op":"down","id":1,"ms":100,"allowed":true,"focus":{"app":"mail","field":"composer","editable":true,"focus_id":"abc","status":"ok"}}
{"op":"start","id":1,"ms":180,"allowed":true,"focus":{"app":"mail","field":"composer","editable":true,"focus_id":"abc","status":"ok"}}
{"op":"up","id":1,"ms":1200,"allowed":true,"focus":{"app":"mail","field":"composer","editable":true,"focus_id":"abc","status":"ok"}}
{"op":"final","id":1,"ms":1290,"allowed":true,"focus":{"app":"mail","field":"composer","editable":true,"focus_id":"abc","status":"ok"},"voice":"unknown","text":"Thanks for the update, I will see you tomorrow."}
```

Use increasing integer turn IDs and monotonic milliseconds. Supply a fresh focus sample on each event, send `observe` on changes and `cancel` on interruption or denied access. The host must enforce permissions and exclude private apps before sending text. Use an opaque focus token. Only a trusted local voice comparison may supply `consistent` or `different`. The default is `unknown`. No speaker model or enrollment is included. The experimental mode accepts an optional `editor_hint` of up to 500 characters from a permitted final event.

Treat `draft` as a preview using the original transcript from `literal_start` onward, `request` as a candidate for normal host checks and `ignore` as no action. In strict mode a deliberate host action may send `recover_draft` with `explicit` true, the same ID and unchanged focus within eight seconds of a rejected eligible hold. Recovery works once. The router retains no transcript for recovery.

See [model sources and licenses](NOTICE.md).
