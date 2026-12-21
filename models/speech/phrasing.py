"""Scores an utterance using existing Kev vectors and an optional question-specific linear head."""

import re

import torch
import torch.nn.functional as F

# Broad linguistic cues only. All weights, including those on word classes, are learned.
sets = [
    "you yourself yourselves ya",
    "your yours",
    "my mine myself",
    "we us our ours ourselves",
    "i me",
    "he him his she her hers they them their everyone everybody somebody someone anybody anyone nobody",
    "this it here there these that those",
    "really just well still though actually right like um uh so okay alright yeah anyway also basically",
    "guy guys kids kid son daughter child children sister brother wife husband mother father mom dad grandparents cousin friend friends family parents colleague boss roommates partner neighbors folks granny grandma grandpa classmates",
    "feel feeling think thought understand believe agree disagree suggest mean saying said prefer say supposed meant wanted deciding remember forgot forget wish sure matter guess opinion idea seems",
    "want wants enjoy enjoyed like liked love hate having fun looking planning trying coming going doing busy together join fancy helpful",
    "hear heard seen saw watch watched met meet tried played playing eaten eat slept sleep working work took take bring brought pick stay staying visit visited leave left come went go been ever sit sitting stood stand wearing wear live lived grew learned got get gave arrive walk drive drove ran",
    "can could would will mind able",
    "did was were had has have does do is are am",
    "what why where when who whom whose how which",
    "before after ago yesterday today tonight tomorrow yesterday last later morning night weekend day recently soon already always",
    "app apps application applications screen display window windows tab tabs microphone sound audio volume output camera video mute bluetooth wifi internet connected connection headset headphones device mac macbook desktop computer phone laptop browser memory battery storage space disk download downloads file files folder folders directory document pdf software version keyboard shortcut key button click icon toolbar menu settings system selected selection clipboard printer password text font code error terminal program page site process charging running installed install backup recording share cursor notifications",
    "calendar schedule appointments meeting meetings appointment date reminder reminders event events alarm timer agenda invitation calls messages mail email emails notification unread contacts drafts notes note inbox list lists subject sender send sent attachment account subscription booking tickets ticket tasks attached",
    "weather temperature cloudy forecast rain snow degrees traffic route nearby nearest closest directions station flight distance convert calculate spell translate definition define search check find show tell explain identify read look summarize search available current latest open saved due status news update updates percentage time hours minutes price cost currency score population speed size music song artist album lyrics play playlist film movie store address meaning",
    "team group person thing things someone somebody people problem example part point way other first one ones rest stuff kind sort work right else hand help give bring need different exactly",
]
lexicons = [set(s.split()) for s in sets]
patterns = [
    r"\b(are|did|were|have|had|would|do|will|why|when|where|can|could|how|should) you\b",
    r"\b(do|can|could|would|will) you (please |just )?(tell|find|see|look|check|show|give|explain|read|remind|help|search|pull|list|identify|let me know|turn|open|switch|set|start|change|play|send|close)\b",
    r"\b(you|your|have you) (ever|guys|think|feel|need|want|reckon|mean|agree|remember|notice|see|hear|watch|enjoy|believe|like|get|go|mind|going|take|make|find|come|pick|try|visit|been|do|say|tell|leave|bring)\b",
    r"\b(how|where|what|why|when|which|who) (do|can|should|could|am|did|would) i\b",
    r"\b(can|could|would|did|will|do|have|are|were|shall|should|why|when|where|how) we\b",
    r"\bwhat (time|date|day|year|month|country|city|number|version)|\bhow (much|many|long|far|late|early|old|fast|often)\b",
    r"\b(you|your|our|we|me|this|that|it|them|here|him|her|there|us|right|too|then|now|up|out|though|something|anyone|again|like|else|one|which|first|back|yet|before|do|way|about)$",
    r"\b(the|that|this|an|a) [a-z]+ (you|we|i|he|she|they)\b",
    r"\b(how|what|where|who|why|when|which) (are|is|was|were|did|do|will|would|can|could|have|has) (your|you|we|our|she|he|they|his|her|their|everyone)\b",
    r"\b(can|may|could|would|will) (i|you|we) (please |just )?(take|borrow|lend|bring|help|have|give|come|join|sit|put|talk|grab|ask|tell|pass|show|hear|see|move|speak|use|meet|stay)\b",
    r"\b(how|where|why|what|when|who|which) (is|was|are|were|did|does|has|have|will|can) (my|the)\b",
]
intro = {
    "well",
    "um",
    "oh",
    "uh",
    "so",
    "yeah",
    "ok",
    "okay",
    "hey",
    "and",
    "like",
    "but",
    "wait",
    "actually",
    "sorry",
    "please",
    "alright",
    "anyway",
}
wh = set("who what where when why how which whom whose".split())
aux = set(
    "do does did can could would should will shall has had have may might must are is were was am".split()
)


def normalize(s):
    s = s.lower().replace("’", "'")
    s = re.sub("n't", " not", s)
    s = re.sub(
        r"'(re|m|d|ll|ve|s)\b",
        lambda m: (
            " " + {"re": "are", "m": "am", "d": "would", "ll": "will", "ve": "have", "s": "is"}[m[1]]
        ),
        s,
    )
    return re.findall("[a-z0-9]+", s)


def indicators(s):
    words = normalize(s)
    core = list(words)
    while core and core[0] in intro:
        core.pop(0)
    first = core[0] if core else ""
    w = set(words)
    terms = [bool(w & lex) for lex in lexicons]
    strings = " ".join(words)
    asks = (
        "?" in s
        or first in wh
        or first in aux
        or (len(core) > 2 and any(x in wh | aux for x in core[:3]) and len(core) != len(words))
    )
    features = [
        *terms,
        *(bool(re.search(p, strings)) for p in patterns),
        first in wh,
        first in aux,
        len(core) != len(words),
        any(x.isdecimal() for x in words),
        len(words) < 5,
        len(words) > 12,
        words.count("you") >= 2,
        terms[0] and terms[2],
        terms[0] and terms[10],
        terms[0] and terms[17],
        terms[0] and terms[18],
        terms[0] and terms[16],
        terms[13] and terms[6],
    ]
    return asks, [float(v) for v in features]


def branch(x):
    return torch.cat([x[:, 0], x[:, 3]], 1)


def representation(x, style):
    if style == "decision":
        return branch(x)
    if style == "choice":
        return torch.cat([x[:, 2] - x[:, 1], x[:, 8] - x[:, 4]], 1)
    if style == "both":
        return torch.cat([branch(x), x[:, 2] - x[:, 1], x[:, 8] - x[:, 4]], 1)
    raise ValueError(style)


def baseline(m, x, f):
    return F.normalize(branch(x) - m["center"]) @ m["w"] + f @ m["ww"] - m["threshold"]


def question_scores(m, x, f, items):
    prior = baseline(m["base"], x, f)
    active = torch.tensor([v[0] for v in items], dtype=torch.bool)
    if not active.any():
        return prior
    z = representation(x, m["style"])
    discrete = torch.tensor([v[1] for v in items])
    candidate = (
        F.normalize(z - m["center"]) @ m["w"]
        + discrete @ m["ling"]
        + prior * m["prior"]
        + f @ m["margin"]
        + m["offset"]
    )
    return torch.where(active, candidate, prior)


# These phrases describe roles, rather than individual commands. No cue alone
# determines the result. The lexical coefficients are fitted with the hidden states.
cues = [
    r"^(i|we) (am|are|was|were|would|will|have|had|just|can|did|do|may|might|should|could|need|want|think|feel|hope|got|guess|know|probably|already|still|made|didn|left|cannot|thought|forgot|sent|really|love|hate|miss)",
    r"\b(i|we) (will|shall|am|are|have|had|might|would|can|could|just|already|still|probably|also|should|cannot)\b",
    r"\b(am|was|are|were|going|trying|planning|want|need|like|able|supposed|have|had|has|forgot|meant) to\b",
    r"\b(sorry|thanks|thank|appreciate|glad|worry|hope|happy|congratulations|miss|awesome|great|nice|excited|good|love|luck|fine|cheers|lovely|absolutely|safe|cool|perfect|wonderful|fantastic|congrats|best|welcome)\b",
    r"\b(today|afternoon|tomorrow|yesterday|later|tonight|morning|evening|breakfast|lunch|dinner|night|days?|weeks?|months?|weekend|monday|tuesday|wednesday|thursday|friday|saturday|sunday|soon|already|minute|minutes|hours?|next|pm|am|early|late|before|after|around|still|anymore)\b",
    r"\b(arrive|arrived|arriving|meet|wait|stop|waiting|stuck|pick|drop|catch|grab|drive|ride|running|heading|walking|leaving|work|home|place|outside|way|there|stay|here|trip|come|leave|go|going|get|getting|bring|free|meet|ready|back|park|left)\b",
    r"\b(ask|call|send|text|message|mail|email|phone|link|reply|invite|talk|check|tell|told|let|heard|read|sent|share|show|chat|hear|forward|reach|number|address|photos|details)\b",
    r"\b(if|when|once|whenever|until|since|while|because|although|soon|yet|or|instead|again|anyway|but|unless|as)\b",
    r"\b(you|we|i|your|me|my|us)\b.*\b(you|we|i|your|me|my|us)\b",
    r"\b(let us|let me|let is|sounds|looks|see you|look forward|looking forward|can not|feel free|by the way|no worries|take care|no rush|thank you|how about|just wanted|just got|say hi)\b",
    r"\b(gonna|gotta|wanna|really|definitely|honestly|probably|pretty|anyway|apparently|actually|soon|maybe|instead|a bit|sort of|a little|already)\b",
    r"^(hi|hey|hello|yep|yeah|great|but|oh|sure|okay|ok|well|yes|all|alright|no|thanks|thank|sorry|please|so|just|cool|absolutely|it is|sounds|that is|that was)\b",
    r"^(and|if|which|with|as|because|the|for|a|an|or|also|that|from|of|where|like|to|about|whereas|in|on|um|uh)\b",
    r"\b(uh|oh|erm|er|um|eh|huh|actually|basically|anyway|like|kind of|sort of|i mean|you know|you see|i guess|indeed|maybe|probably|perhaps|exactly|i suppose|yeah|right|so|well)\b",
    r"\b(the|a|an|this|it|that|these|those|which|one|of|they|their|his|its|our)\b.*\b(the|a|an|it|this|that|of|these|their|those|one|which|they|our|is)\b",
    r"\b(the|a|an|of|in|as|for|with|or|from|at|if|and|this|that|to|is|would|could|then|so|about|which|because|really|right|now|mean|but|on|well|yeah|okay|ok|here)$",
    r"\b(there is|there are|we have|going to be|should be|will be|this is|can be|would be|which is|one of|kind of|part of|all of|what about|do we|are we|how we|have to|is it|if we|could be)\b",
    r"\b(about|another|something|other|also|point|things?|more|each|all|kind|then|someone|somebody|that|some|so|different|these|those|themselves|everybody|somewhere|anything|everything)\b",
    r"\b(she|he|we|they|them|it|this|those|that|our|there|here|people|group|anyone|someone|everybody)\b",
    r"\b(what|how|where|why|who|which|whose|when|does|did|have|has|should|could|would|are|can|do|shall|will)\b.*\b(we|this|it|one|that|there|those|these|they|their|us|our|them)\b",
    r"\b(you|your|we|me|my|i|us|mine|our)\b",
    r"\b(i|we|my|mine|me|our|us)\b",
    r"\b(we|i|he|she|they|it|that|this|there|who|what|you) (will|can|would|am|is|are|was|were|did|do|had|have|not|has|just|got)\b",
    r"\b(yes|ok|right|oh|yeah|okay|so|well|i see|no)$",
    r"\b(you|we) (be able to|have time|mind|free|available|want to|let me|please|think we|still|send|call|meet|bring|grab|check|make|switch|pick|tell|know|hear|need|speak|ask|see)\b",
]
speech_patterns = [re.compile(p) for p in cues]


def extra(text, old):
    tokens = normalize(text)
    words = " ".join(tokens)
    vals = [bool(p.search(words)) for p in speech_patterns]
    a, b, c, d, t, move, send, join, people, phrase = vals[:10]
    person = vals[20]
    selfref = vals[21]
    repeated = any(x == y for x, y in zip(tokens, tokens[1:]))
    n = len(tokens)
    vals.extend(
        [
            n < 4,
            4 <= n <= 6,
            7 <= n <= 12,
            n >= 16,
            min(n / 18, 1.0),
            repeated,
            old[0],
            d and person,
            selfref and t,
            selfref and move,
            selfref and send,
            people and join,
            not person and not vals[22],
            phrase and person,
            person and t,
            people and t,
            people and send,
            person and move,
            bool(set(tokens) & wh),
            len(set(tokens)) / max(1, n),
        ]
    )
    return old[1] + [float(x) for x in vals]


def features(base, x, margins, texts):
    items = [indicators(t) for t in texts]
    earlier = question_scores(base, x, margins, items)
    active = torch.tensor([i[0] for i in items])
    q = baseline(base["base"], x, margins)
    lexical = torch.tensor([extra(t, i) for t, i in zip(texts, items)])
    return earlier, active, lexical, q


def adjust(m, x, f, previous, question, lexical, gate):
    vector = F.normalize(representation(x, m["style"]) - m["center"])
    z = vector @ m["w"] + lexical @ m["lex"] + f @ m["margin"] + gate * m["gate"] + m["bias"]
    z = (
        z
        + previous * torch.where(question, m["question_weight"], m["other_weight"])
        - torch.where(question, m["question_cut"], m["other_cut"])
    )

    if "message" in m:
        head = m["message"]
        v = representation(x, "both" if head["style"] == "combined" else head["style"])
        msg = F.normalize(v - head["center"]) @ head["w"] + lexical @ head["lex"] + head["bias"]
        recovery = msg + z * torch.where(question, head["qscale"], head["scale"]) - head["cut"]
        z = torch.maximum(z, recovery)
    return z
