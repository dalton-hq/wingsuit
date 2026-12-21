"""Features for the optional dialogue model."""

import re

import numpy as np

from audience import AGREEMENT, DIGITAL, ROOM, act, words
from policy import EDIT, IN_ROOM, META, OPERATE, REVISION, SOFTWARE, TOOL


def descriptors(s, app):
    t = words(s.text)
    n = len(t.split())
    test = lambda pattern: bool(re.search(r"\b(?:" + pattern + r")\b", t))
    init = lambda pattern: bool(re.match(r"^(?:" + pattern + r")\b", t))
    plural = test(
        "your team|we|our|us|ours|everybody|everyone|anyone|somebody|someone|anybody|all of you|one of you|you guys|you all|team|you both|folks|whoever|friends|group|any chance|any word|my end|your end"
    )
    remote = test(
        "tomorrow|next|week|weekend|yesterday|tonight|today|monday|tuesday|wednesday|thursday|friday|saturday|sunday|later|morning|afternoon|evening|meet|call|schedule|free|available|plans|reservation|lunch|rehearsal|for the|for our|meeting|attached|confirm|let me know|appreciate|love to|forward to|hear from|send over|join|happy to|thanks for|would love"
    )
    open_ = init(
        "i m|i ll|i ve|hi|hello|sorry|thanks|i d|my|we|our|if|when|please let|thank|any chance|i hope|just wanted|can we|could we|let s|would you|would it|are we|see you|have a|hope"
    )
    indirect = test("he|she|they|him|her|them|his|their|yours|hers|ours|theirs")
    action = init(
        "try|mind|tell|have|show|give|take|move|turn|keep|send|save|come|go|read|let|stop|watch|hold|wash|wipe|get|hang|look|stick|leave|open|close|push|press|start|set|select|go|listen|check|be|ask|pass|please|put|bring|pull"
    )
    upclose = test(
        "for a second|for a sec|real quick|a minute|right there|me that|right here|just here|on there|right now|stand|sit|leaning|where you|your side|off the|behind|mine|yours|yep|careful|hold on|wait|your left|your right|you said|here look|well done|nice catch|still got|a bit|over there|which one|turn it|this one|the other|that one|next to|under|pass me|by your|in there|on it|behind you|where did you|have you got|can i borrow|remember when|how much|borrow|lift|put that|a little|can you hear|shut|me a hand|could you get|can you get|you want|you need|do you remember|your hand|on your|of mine|don t touch|can i see"
    )
    direct = init(
        "no|yes|yep|nope|sure|yeah|wait|oh|right|that s|it s|just|that one|this one|i think|i thought|you|here|he s|i don t|i did|because|there|it was|a bit|look|all right|that was|that would|hang on|better|much better|easy|please don t|now|the one|go ahead|not|almost|probably|nothing|one|two|three"
    )
    general = test(
        "what should|what would|how can you|how do you|what can you|why would|why do|where had|when you|if you|you might|you may|your own|you ll|you ve got|have you ever|sometimes|until|could be|after|before|first|so that|wherever|as soon as"
    )
    second = test("you|your|yours|yourself")
    loc = bool(ROOM.search(t) or IN_ROOM.search(t) or upclose)
    edit = bool(DIGITAL.search(t) or REVISION.search(t) or META.search(t))
    utility = bool(TOOL.search(t) or SOFTWARE.search(t) or EDIT.search(t))
    asking = act(s.text) != "comment"
    doc = app == "document"
    ismeeting = app == "meeting"
    business = app == "mail"
    conversation = app == "messaging"
    low = s.request < -2
    plural_addressee = test(
        "one of you|all of you|you guys|both of you|you all|anyone|anybody|everybody|everyone|any of you|team|whoever|my end|your end"
    )
    temporal = test(
        "monday|tuesday|wednesday|thursday|friday|saturday|sunday|tomorrow|weekend|next week|tonight|later|yesterday|soon|this week|afternoon"
    )
    narrative = test(
        "would|could|was|were|had|used to|will|might|should|always|every|never|might|before|after|first|once|when|if|while"
    )
    portable = test(
        "over there|put it|this one|the one|that one|there|that|those|these|one|it|this|here|now|just|again"
    )
    return np.array(
        [
            plural,
            remote,
            open_,
            indirect,
            action,
            upclose,
            direct,
            general,
            second,
            loc,
            edit,
            utility,
            asking,
            doc,
            ismeeting,
            business,
            conversation,
            low,
            plural_addressee,
            temporal,
            narrative,
            portable,
            n / 8,
            min(3, (len(t) - 36) / 18),
            n <= 6,
            n >= 10,
            n >= 13,
            action and not doc,
            action and doc,
            doc and general,
            doc and narrative,
            doc and not second and not portable,
            doc and not direct,
            plural and not doc,
            (plural or remote) and ismeeting,
            (remote or open_) and not doc,
            second and business,
            second and not remote and not plural,
            general and not doc,
            not loc and not direct,
            not loc and not direct and n >= 8,
            indirect and n >= 8,
            not loc and n >= 9 and low,
            not direct and n >= 9 and not loc and not action,
            low and plural,
            loc and not plural,
            action and portable,
            not direct and not portable and n >= 8,
            asking and second and not plural and not business,
            init(
                "can you|could you|will you|would you|are you|is that|have you|do you|do i|can i|is it"
            ),
            init("what|who|how|why|where|when|which"),
            init("i|we|you|she|he|they|it"),
            init("the|a|an|my|our"),
            init("please|could|would|dear"),
            bool(AGREEMENT.match(t)),
            bool(OPERATE.match(t)),
            test("your|you"),
            test("our|we|us"),
            test("me|i|my"),
            init(
                "i|my|we|let s|if|the|there|at|in|we re|this|that|the|some|once|my|her|his|he|she|their|our|when|yesterday|last|during"
            )
            and not direct,
        ],
        np.float32,
    )


def context_features(s, app, vec, history):
    base = descriptors(s, app)
    ts = []
    for who in ["different", "own_draft", "own_task", "own_ignore"]:
        sims = [float(v @ vec) for tag, v, question in history if tag == who]
        ts.extend([bool(sims), max(sims or [0]) * 3])
    near, nd, draft, dd, task, td, ignored, ig = ts
    last = bool(history and history[-1][0] == "different")
    question = last and history[-1][2]
    tied = nd > 0.65 or ig > 0.65
    linked = max(dd, td) > 0.65
    return np.concatenate(
        [
            base,
            ts,
            [
                last,
                question,
                tied,
                linked,
                nd - dd,
                nd - td,
                max(dd, td) - max(nd, ig),
                linked and not tied,
            ],
            base[:12] * last,
            base[:12] * question,
            base[:12] * tied,
            base[:12] * linked,
        ]
    ).astype("f")
