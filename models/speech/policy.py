"""Classify a spoken turn as a request, background or literal preview."""

import re

from turns import Decision, explicit, ignore

# Broad application vocabulary helps separate device requests from literal messages.
SOFTWARE = re.compile(
    r"\b(?:app|screen|desktop|settings?|wifi|wi fi|bluetooth|volume|sound|camera|microphone|mic|display|mute|unmute|headset|headphones?|mac|laptop|memory|battery|keyboard|shortcut|clipboard|windows?|tabs?|icons?|buttons?|menu|toolbar|cursor|selection|selected|screenshots?|folders?|downloads?|file|files|browser|password|notifications?|permissions?|links?|urls?|webpage|pdf|documents?|inbox|unread|attachments?|captions?|chat|video|view|calendar|schedule|alarm|timer|reminder|contact|code|debug|error|warning|terminal|printer|command|process|format|language)\b"
)
EDIT = re.compile(
    r"\b(?:paragraphs?|words?|sentences?|headings?|titles?|font|introduction|text|grammar|spelling|spellcheck|subject|page|section|list|bullets?|draft|footnotes?|characters?|punctuation|lines?|footer|header|signature|table|columns?|rows?|slide|summary|email|message|reply|tone|style|formal|shorter|concise|friendly|polite|clarity|clearer)\b"
)
OPERATE = re.compile(
    r"^(?:(?:can|could|will|would) you )?(?:please )?(?:start|stop|launch|open|close|reopen|search|find|show|move|switch|turn|enable|disable|set|dim|look up|scroll|paste|copy|undo|redo|save|print|click|go to|go back|read|mute|unmute|make|select|delete|remove|add|change|format|bold|insert|replace|fix|take|send|check|correct|review|count|suggest|convert|calculate|summari[sz]e|compare|highlight|translat\w*|rewrit\w*|rephras\w*|shorten|explain)\b"
)
META = re.compile(
    r"\b(?:how (?:do|can|would|should) i|where (?:do|can|would|should) i|on (?:my|the|this) (?:screen|computer|mac)|this (?:app|page|document|window|text|draft|file|message|tab|email|thread|chat|selection)|word count|how many (?:times|words|pages|characters)|what does (?:this|the)|how (?:do|can) you|is there a way to)\b"
)
BYSTANDER = re.compile(
    r"\b(?:you (?:guys|were|said|think|remember|went)|were you|did you|have you|you ever|can anyone|could someone|can somebody|can the person|on your way|tell (?:him|her|them)|show us|give us|you all|hang on|hold on|wait a|give me a second|say that again|repeat that)\b"
)
QUOTED = re.compile(
    r"\b(?:he said|she said|they asked|the (?:instructions?|message|manual|sign) says?|please (?:let|tell|ask|include|bring)|before (?:we|you)|if you|when you|you prefer|you mind)\b"
)


def _initial(action, focus, s, history):
    if focus.private or action in ("ask", "dictate") or s is None:
        return explicit(action, focus)
    if action not in ("hold", "tap", "none"):
        return ignore("invalid_action")
    body = focus.body
    held = action == "hold"
    passive = action == "none"
    calling = focus.app == "meeting" or history.call
    t = " ".join(re.findall("[a-z0-9]+", s.text.casefold()))
    software = bool(SOFTWARE.search(t))
    editing = bool(EDIT.search(t))
    op = bool(OPERATE.search(t))
    meta = bool(META.search(t))
    other = bool(BYSTANDER.search(t))
    literal = bool(QUOTED.search(t))
    named = bool(re.match(r"^(?:hey |ok |okay )?kev\b", t))
    app_task = meta or ((software or editing) and (op or s.request > 0))
    # A physical push can address Kev without naming an app. Far less evidence
    # is available in a hands-free session or during a call.
    task = (
        s.request + 2.6 * meta + 1.3 * software + 1.35 * (op and editing) - 2.7 * other - 2.3 * literal
    )
    owner = history.voice == "consistent"
    if history.voice == "different":
        return ignore("other_voice")
    command = s.category == 6 and s.request > 1
    direct = s.category == 7 and s.prior > 9 and s.request > -0.8
    if passive and calling and not body:
        return (
            Decision("request", "meeting_request")
            if s.in_call and not other
            else ignore("meeting_background")
        )
    if s.accepted and not literal:
        if named and (task > 0 or app_task):
            return Decision("request", "addressed")
        if (
            held
            and not body
            and (
                task >= -0.6
                or s.prior >= 3
                and s.request >= -1.5
                and (not calling or t.startswith(("can ", "could ", "how ", "why ", "which ", "what ")))
            )
        ):
            return Decision("request", "held_request")
        if (
            held
            and body
            and (
                (app_task and task >= -0.7)
                or (direct and not other)
                or command
                or task >= 2.15
                or (s.in_call and s.request >= 0 and not other)
            )
        ):
            return Decision("request", "inferred_request")
        if not held:
            if (
                not other
                and (not passive or app_task)
                and (
                    command
                    and task >= 4.5
                    or (direct and task >= 2.35 and (not calling or s.prior >= 16))
                )
            ):
                return Decision("request", "direct_request")
            if (
                app_task
                and not other
                and (not (passive and calling) or meta or task >= 2.5)
                and (op or meta or task >= 2.1)
                and (task >= 1 or (op and editing and s.category == 6))
            ):
                return Decision("request", "app_request")
            if (
                not calling
                and not other
                and task >= (6.5 if passive else 4.1)
                and (op or software or not passive)
            ):
                return Decision("request", "likely_request")
    if not body:
        return ignore("no_supported_destination")
    # No upgrade to an assistant request when Kev's previous binary gate rejected speech.
    if not held and app_task and (op or meta or task > 2.1) and not literal:
        return ignore("unclear_task")
    if not held and history.discarded:
        return ignore("recently_discarded")
    if held:
        if not owner:
            likely_message = s.request < -5 and s.social < 1 and s.meeting < 0.4
            if not likely_message and s.category in (0, 1, 2) and s.prior < -4:
                return ignore("likely_interruption")
            if not likely_message and s.directed < (-1.7 if s.category in (4, 5) else 0.0):
                return ignore("likely_interruption")
        elif s.meeting > 2.6 or s.social > 2.6 or (other and s.category == 3 and s.social > 0):
            return ignore("likely_interruption")
    elif owner and not calling:
        if s.meeting > 0.7 or s.social > 1.6 or (other and calling):
            return ignore("interruption_while_writing")
    elif action == "tap":
        if (
            (other and not literal and s.request > -1.9)
            or s.directed < 0.1
            or (calling and s.category != 4 and s.directed < 2.0)
        ):
            return ignore("hands_free_background")
    else:
        if (
            calling
            or other
            or s.category not in (4, 5)
            or s.directed < 2.35
            or s.request > -2
            or s.prior < 0
        ):
            return ignore("insufficient_intent")
    return Decision("draft", "automatic_preview")


# Separate references to a physical audience from descriptions of software controls.
IN_ROOM = re.compile(
    r"\b(?:your (?:left|right|feet|foot|hand|head|seat|chair|arm|leg)|(?:give|pass|bring|hand|grab|carry|hold|move|take|lift|put) (?:me |us |it |this |that |these |those )?(?:the |a |my |your |that |this )?(?:bag|glass|cup|chair|bottle|keys|charger|coat|plate|towel|pen|box|cable|umbrella|phone|coffee|water|one|it)|come here|stand (?:there|here|still)|look out|watch out|behind you|next to you|by your|out of the way|hold still|on your way out|can you hear me|excuse me|let me (?:by|through))\b"
)
DIRECT = re.compile(
    r"^(?:(?:hey|oh|so|sorry|wait|no|well|yeah|okay|ok|actually) )?(?:(?:can|could|will|would|do|did|have|are|were) you|is that|are those|you (?:want|need|got|have)|where did you)\b"
)
REVISION = re.compile(
    r"\b(?:bold|italics?|underline|indented?|indentation|capitaliz\w*|uppercase|lowercase|punctuation|spelling|typo|spell|grammar|wording|worded|synonym|phrase|rephrase|reword|polish|shorten|trim|condense|revise|redraft|rewrite|formal|polite|less|shorter|longer|friendlier|clearer|nicer|better way|better word|another word|another way|ways to|sound(?:s)? (?:too|a bit|a little|like)|make (?:this|it|that) (?:sound|read)|instead of|i meant)\b"
)
INFO = re.compile(
    r"^(?:what|why|when|where|whose|which|who|how|is there|do i|can i|could i|did i|have i|does (?:this|that|it))\b"
)
TOOL = re.compile(
    r"\b(?:timer|remind|alarm|appointment|event|on my|on the screen|day after|last time|calendar|schedule|weather|date|time zone|outlook|price|cost|distance|definition|meaning|temperature|reservation|translate|convert|calculate|measurement|pronounce|availability|booking|capacity|percent|currency|dollar|pounds|grams|hours|minutes|days|degrees|train|flight|traffic|directions|route|map|nearby|nearest|battery|forecast|block out|look up|pull up|zoom in|zoom out|screen shot|print|search|undo|redo|attach|add to|log in)\b"
)
OPENING = re.compile(
    r"^(?:let s|we|i|you|thanks|thank|hi|hello|hey|hope|see you|sorry|yes|no|happy|please let|please tell|please bring|please ask)\b"
)


def decide(action, focus, s, history):
    if focus.private or s is None or action in ("ask", "dictate"):
        return explicit(action, focus)
    voice = history.voice
    p = _initial(action, focus, s, history)
    if voice == "different":
        return ignore("other_voice")
    text = " ".join(re.findall("[a-z0-9]+", s.text.casefold()))
    software = bool(SOFTWARE.search(text))
    editing = bool(EDIT.search(text))
    operate = bool(OPERATE.search(text))
    revision = bool(REVISION.search(text))
    info = bool(INFO.search(text))
    tool = bool(TOOL.search(text))
    meta = bool(META.search(text))
    person = bool(DIRECT.search(text))
    meeting = focus.app == "meeting" or history.call
    active = action in ("hold", "tap")
    body = focus.body
    if not active and not body and meeting:
        return p

    if active and not software and not (tool or meta or editing):
        if IN_ROOM.search(text) and (s.category in (0, 3, 6) or person):
            return ignore("physical_conversation")
        if person and s.category == 3 and s.social > -0.45:
            return ignore("personal_exchange")
    if s.accepted:
        if (
            not person
            and body
            and revision
            and (editing or operate or info or (active and s.category == 6))
        ):
            return Decision("request", "writing_help")
        if (
            active
            and info
            and (tool or meta or (not body and s.category == 7) or (s.category == 7 and s.request > 0))
        ):
            return Decision("request", "information_request")
        if (
            active
            and tool
            and not person
            and (
                operate
                or s.category == 6
                or text.startswith(("block ", "schedule ", "look up ", "remind ", "pull up "))
            )
        ):
            return Decision("request", "utility_request")

    if p.route == "request" and body and action == "hold":
        # Treat procedural language in documents as text unless there is real
        # evidence of an editing operation, software command or question.
        if not (operate or revision or meta or tool or editing or software or info or person):
            if s.request < 2.5 and s.category != 6:
                return Decision("draft", "literal_prose")
        if OPENING.search(text) and s.request < 1 and not (meta or tool or revision):
            return Decision("draft", "message_opening")
    return p
