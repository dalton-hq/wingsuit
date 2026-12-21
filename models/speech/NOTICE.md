# Wingsuit speech routing assets

The Python and Swift runtime and Wingsuit's additional classifiers are by the Wingsuit authors (2026) under the project's MIT license.

The modified `weights/head.pt` derives from [Kev 0.8B by Jared Palmer](https://huggingface.co/jaredpalmer/kev-0.8b/tree/bf75a6a8848ea6960ff2ed108d9ed44c2941174f), released under the [Apache License 2.0](KEV-LICENSE). Wingsuit modified the pointer projections and biases for speech, dictation, risk and turn completion in December 2026. The distributed pointer head stores its projections and biases in 16-bit floating point and loads them into Kev’s original layers. The upstream LoRA adapter, tokenizer and [Qwen3.5 0.8B Base](https://huggingface.co/Qwen/Qwen3.5-0.8B-Base) weights are separate downloads. The standalone runtime uses the installed Kev environment.

Wingsuit trained the classifiers with scripted examples and features derived from English speech transcripts. The original source material is excluded from this distribution.

- [AMI Meeting Corpus](https://groups.inf.ed.ac.uk/ami/download/), manual annotations by the AMI Consortium, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Selected dialogue turns and derived reply pairs.
- [NLTK Switchboard sample](https://www.nltk.org/book/ch02.html) from TalkBank Switchboard Corpus 0.1. Speech data and transcripts copyright 2000 University of Pennsylvania. Additional transcriptions and annotations belong to their respective authors. [Open Content License](http://opencontent.org/opl.shtml). Selected and normalized turns and adjacent replies.
- [SLURP](https://github.com/pswietojanski/slurp), Emanuele Bastianelli and colleagues, textual data under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Selected request transcripts.

The classifiers produce routing hints. They cannot authenticate a speaker or authorize an action. Retain the host's independent safety and confirmation checks.
