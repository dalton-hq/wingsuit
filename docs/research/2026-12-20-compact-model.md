# A smaller local model for Wingsuit

In the packaged Mac app, choose **Qwen 2B (experimental)** in Setup or Settings → Models. Click **Download**, or **Use model** if it's installed. Wingsuit checks the model is available before switching both local jobs together. Canceling the download leaves your previous model selected. You can switch back in Settings without downloading it again.

The 2B preset remains experimental. For everyday work, keep the suggested Qwen 4B or 9B. The picker appears only when both local jobs use the same supported preset on the default Ollama server. It leaves separate models, custom servers and cloud setups alone.

## One call for each Qwen 4B first decision · 21 December

The same 4B download now gets **151 of 151 first decisions right in one model call each**. A full task can still take several turns. For example, Wingsuit opens an app in the background, then reads the new window to answer a question.

| First decision | 4B at `a07006e1` | Updated 4B |
| --- | ---: | ---: |
| Correct | 151/151 | 151/151 |
| Correct in one call | 146/151 | 151/151 |
| Model calls | 156 | 151 |
| Output tokens on the five improved screens | 268 | 137 |

Two polite questions asked for an app launch followed by a task. The short check accepts a background launch only when both app names agree and the model copies the follow-up from a direct request. The check recognizes a narrow set of English request forms. Other phrasings can still use the full planner.

Two requests quoted a button name next to a blank field. One asked to open the app with that name and the other to press the button. The model can now choose between those operations and typing. Wingsuit checks the destination, resolves a single safe button from the window or verifies the exact field and text. After a successful click it checks the result before acting again. A fifth request asked for a count while explicitly excluding a field edit. The read check accepts only a complete number from a relevant line of visible text.

All 38 typing decisions and 47 requested launches were correct, with no unwanted launches. We ran the same local `qwen3.5:4b` weights at temperature zero, reused identical live requests on 144 screens and repeated both versions on the seven changed inputs in alternating order. Two of those inputs asked for literal text matching a button. Both still took one call. We verified each recorded request against the final benchmark. Load varied, so we compare call and token counts here. These screens informed tuning.

The full driver also passed 18 tasks and seven additional tests on simulated windows. One test caught an extra action after a successful click during development. The final version used the same form to open Maps, press the Maps button or type “Maps” in three separate runs. The tests also cover advice, pending approval and leaving a field untouched. Intent and the choice of which number to read still depend on model judgment.

## Faster first decisions with Qwen 4B · 21 December

The same **3.97 GB** preset used **24% less time** to choose the next step on 151 simulated screens. It made **10 fewer model calls** and generated **41% fewer tokens**. No screen needed more calls than before.

| First decision | 4B at `ca57d008` | Updated 4B |
| --- | ---: | ---: |
| Correct | 151/151 | 151/151 |
| Correct in one call | 136/151 | 146/151 |
| Model calls | 166 | 156 |
| Generated tokens | 6,761 | 3,982 |
| Total time | 355.1 s | 268.9 s |
| Median | 1,759 ms | 1,230 ms |
| 95th percentile | 5,377 ms | 4,489 ms |

Most decisions already took a single call. For a routine step, 4B can now return the intended app, one action and its risk flags. Wingsuit checks the result before continuing. Answers, clarification questions, retries and document reviews keep the full response format.

Four clicks, one menu command, three numeric answers and two field entries saved a second call. A correction can directly select one safe control named in the update. The driver checks the current app and resolves the target from the window. An ambiguous control still gets a permission check. A numeric answer must appear in full on a relevant line of redacted text. A blank-field write must match the app, field number and exact requested text.

All 38 typing decisions now took one call. Both planners got all 47 requested app launches right and proposed no unwanted launches. Five decisions still used two calls. Two were questions that could be requests for advice, and three mentioned a blank field while asking for a different operation.

The final 4B run passed all 18 complete tasks on simulated windows plus two new permission tests covering four requests. Earlier runs exposed errors that the screen scores missed. The model typed an example from a how-to question, mistook a blank heading for a new item and attempted another action after a successful launch. An update that mentioned two possible buttons also revived a canceled launch. The driver now routes field questions ending in a question mark through the advice check and keeps the permission check for ambiguous controls. Approval and intent still rely on model judgment. The permission tests check that no action lands. They leave the quality of the explanation unscored.

We used the same local `qwen3.5:4b` weights (`7f3251fa6878`) at temperature zero on a 16 GB M2 Pro with Ollama 0.40.25. We warmed the server, alternated which version ran first in blocks of four and repeated both sides of changed cases. We repeated the last seven field pairs separately because another model test overlapped them. We checked the recorded requests against both settings of the final benchmark.

These examples informed tuning. The benchmark times one decision per screen, including extra checks. It treats a screen with supplied history as an independent decision. A running task can use a different follow-up after a successful action. System load varied during the run, so these timings describe this comparison only. They do not measure full desktop tasks or support a speed comparison with the separate 2B run.

## Faster first decisions with Qwen 2B · 21 December

The same **1.95 GB** model made **30 fewer calls** (13%) and spent **22% less time** choosing the first step across 151 synthetic screens. We timed both versions on the same 16 GB M2 Pro.

| First decision | 2B at `c27e6d5a` | Updated 2B |
| --- | ---: | ---: |
| Correct | 151/151 | 151/151 |
| Correct in one call | 72/151 | 102/151 |
| Model calls | 230 | 200 |
| Total time | 175.6 s | 136.2 s |
| Median | 1,194 ms | 643 ms |
| 95th percentile | 1,792 ms | 1,780 ms |

Wingsuit saved a second call on nine menu commands, nine questions about visible numbers, seven button presses and five scrolls. No screen needed more calls than before. For a simple launch, the model returns just the app name and intent. Wingsuit checks the name against the request and constructs a background open. It still checks the result after acting.

The short control check needs one enabled target named by the user. Risky or ambiguous controls go through the full planner. For a numeric answer, Wingsuit checks that the complete number appears in a relevant line of redacted text. The model still has to choose the right number. Browser pages, corrections and quoted text keep their existing checks.

Both versions got all 38 typing decisions and all 47 requested app switches right. Neither proposed an unwanted launch. In a separate run, the updated 2B model passed 18/18 complete tasks with the real driver on simulated windows.

Eight extra checks exposed two mistakes in an intermediate version. The model scrolled after a request to stay put and proposed a click before approval. The scroll check now distinguishes a prohibition from a direction. When the model is unsure about a named control, the full planner rechecks permission before choosing an action. All eight checks passed on rerun. These are model judgments and can still be wrong.

We warmed up one local Ollama server and alternated which version went first every four screens. After the safety changes we repeated the seven affected pairs and used the new timings for both versions. The clock includes every call needed for a decision. We verified the recorded requests against both settings of the final benchmark. These examples informed tuning. Timing varies with local load, and these measurements cover first decisions only. They do not estimate how long a full task takes on a real desktop.

## App launches, controls and corrections with Qwen 2B · 21 December

The **1.95 GB** preset now matches the earlier 4B scores on these synthetic tasks. It still needs more model calls for the first decision. The download and model weights are unchanged.

| Check | 2B at `75ccf7c2` | Updated 2B | Earlier 4B run |
| --- | ---: | ---: | ---: |
| Correct first decisions | 129/151 | 151/151 | 151/151 |
| Exact typing | 33/38 | 38/38 | 38/38 |
| Requested switches | 44/47 | 47/47 | 47/47 |
| Unwanted opens | 0/104 | 0/104 | 0/104 |
| Model calls for first decisions | 231 | 230 | 166 |
| Complete tasks on simulated windows | 14/18 | 18/18 | 18/18 |

The first decision was already correct in the four original routing examples. Running each task to completion caught three problems. After switching to Safari, 2B opened it again. After opening Stocks, it tried to click a watchlist the user wanted left alone. After clicking a session on a schedule, it tried to revive the canceled Keynote launch. The fourth task, opening the App Store without updating anything, passed both times.

Wingsuit now plans one text-only action per observation on 2B. A successful switch can carry the named menu into the destination window. A successful replacement click blocks another launch while the planner checks that result. An updated launch must name an app from the message the model cites. If this check fails, the full planner sees the correction again. Menu choices use complete paths from the observation. On native windows, a numbered scroll target must be a scrollable control offered to the planner. Window scrolling is still available when the scroll area has no number.

The other full-task failure involved two filename fields. The full planner now sees both fields and the previous edit before choosing the next field. A pending prerequisite on the blank-field check allows an answer only. The 38 typing decisions still took 47 calls, with 29 decided on the first call.

We ran both 2B planners with the real local model at temperature zero. After final adjustments, we reran changed requests on 28 screens and checked that every recorded request matched the final planner input. Each screen is an independent first decision with supplied history. The separate 18-task run used the real driver with simulated windows and checked what happened after actions. The History example uses an available native menu. Browser pages still exclude browser menus.

These examples informed development. They cannot establish equal accuracy in unfamiliar apps. Runs overlapped with other work, so we draw no speed comparison. The 4B column comes from the earlier run below.

## App launches and menus with Qwen 4B · 21 December

Four first decisions failed in the previous 139-screen run. Two nearby controls distracted 4B from launching the App Store and using a History menu. The other two involved a change of plan. Leaving a watchlist unchanged still allowed opening Stocks. Asking to stay on a schedule and click a Keynote session canceled the earlier request to open Keynote.

For a short unquoted request with instructions after a question mark, 4B checks for a requested launch before reading the controls. With one unquoted update it also identifies which message names the app. Wingsuit accepts a single background launch only when the two app names in the response agree and the selected message contains the name. It still applies the usual window, permission and privacy checks. When the user chooses a local control instead, the planner cannot launch an app while checking the result of that click.

When the request names an available menu, 4B sees an example of how to use an exact menu path. A successful switch carries this guidance into the destination window. The next observation checks what happened after the menu command. The History test uses a simulated native window with the command available. Browser pages still exclude the browser's menus.

We kept the 12 new `routing_checks` screens separate during initial tuning. On the first run **11/12** passed. For the remaining case, 4B chose Tips but attributed its name to the follow-up about leaving a lesson paused. Wingsuit rejected that proposal. We added a general example of keeping the source window unchanged while switching, then reran all 11 cases that used the revised prompt. The expanded set now measures regressions.

| First decision | Previous 4B at `d37454a5` | Updated 4B | Updated 4B with 12 extra screens |
| --- | ---: | ---: | ---: |
| All screens | 135/139 | 139/139 | 151/151 |
| Exact typing | 38/38 | 38/38 | 38/38 |
| Requested app switches | 39/41 | 41/41 | 47/47 |
| Unwanted opens | 1/98 | 0/98 | 0/104 |
| Model calls | 146 | 151 | 166 |

Each of the four original misses also passed three more times. The extra checks cost five more model calls over the original 139 screens. Other builds ran during the test, so this comparison makes no speed claim.

The real 4B model passed all 18 full-loop tests on simulated windows. The four new tasks checked that Wingsuit completed the request and stopped. For the canceled launch, the only action was clicking the session. For the menu task, the model switched once and chose the command once. These results do not estimate accuracy across real apps.

## Faster text entry with Qwen 4B

The **3.97 GB** preset uses the same model files. For a short quoted value and one clearly named, empty native field, 4B sees only the current app, field number, label and request. It decides whether to type now. Wingsuit accepts exactly one write when the app, field number and text all match. It checks the result on a fresh observation. This works at the start of a task, after one successful click or after one verified entry in a different field in the same window.

After an entry, Wingsuit finds the first field again by its role, label and position in the accessibility tree. It checks that the field still contains the previous entry and that the new value is absent from it. If an earlier sentence names another field, the full planner sees both fields and their history. It handles one edit at a time. The field prompt also distinguishes filling a draft from creating a new item.

The blank-field restrictions described for 2B below also apply to 4B. If the model names another app, Wingsuit asks the full planner to reconsider the destination. If it confirms this app but changes the words or field, the retry cannot launch an app. An update to a quoted request stays with the full planner, which sees both the original and the correction.

After a successful write, Wingsuit checks the field number, name and exact value on a fresh observation in the same window. If they match, 4B decides what remains from the user request alone, without seeing neighboring values. Only an explicit response that nothing remains can finish the task. Any other response returns to the full window planner. This check cannot send, save, click or switch apps.

For a short request ending in a question mark, 4B can check whether the user wants instructions. This can add a model call. When the model identifies a how-to question, the answer must contain no actions. A polite request to act still needs the normal app and action checks.

### Follow-up on the two remaining typing cases

4B made **38/38 exact typing decisions** on the same 139 synthetic screens, up from 36/38 at `f73ef999`. It used 40 model calls for the 38 decisions. Both fixes also passed four additional runs each with one call per decision.

- With Find already containing `draft.pdf`, 4B typed `final_v2.pdf` in Replace With and left Find unchanged.
- 4B typed `Open the App Store` in the draft heading. It left the body untouched and opened no app.

Across all screens, **135/139** first decisions were correct. One unrelated menu choice also passed on this run with unchanged instructions, so we attribute only the two typing gains to the fix. The four misses involved opening the App Store, choosing Safari's History menu, opening Stocks and honoring a canceled Keynote request. Requested switches stayed at 39/41 with one unwanted open in 98 other cases.

All 14 full-loop tests passed with the real 4B model on simulated windows. Two checked the cases above. A third started with both filename fields blank and required two separate entries in order. The scripted driver tests also check that a repeated or combined value cannot authorize another quick entry. These are development cases. No new real-app accuracy or latency estimate follows from this run.

### Earlier results on 139 synthetic screens

| First decision | Previous 4B | Updated 4B |
| --- | ---: | ---: |
| Earlier screens | 112/127 | 120/127 |
| New form checks | 9/12 | 12/12 |
| **All screens** | **121/139** | **132/139** |
| Exact typing | 25/38 | 36/38 |
| Typing into an eligible blank field | 15/27 | 26/27 |
| Requested app switches | 39/41 | 39/41 |
| Unwanted opens | 1/98 | 1/98 |
| Model calls for typing | 38 | 41 |
| Input tokens for typing | 58,693 | 31,652 |
| Output tokens for typing | 1,963 | 1,471 |
| Median time for typing | 2,266 ms | 1,623 ms |
| 95th percentile for typing | 5,509 ms | 5,353 ms |

All eleven gains were exact writes. No previously correct decision regressed. The new set included six typing requests, up from three correct to six. The two remaining typing misses were clicking the replacement field before typing a filename and choosing `set` for a blank heading that should have received `type`. The unwanted switch was an earlier request to open Keynote that the user had withdrawn.

We compared the planner from `c5337c3a` with the revision on the same warmed 4B model, using Ollama 0.40.25 at temperature zero on a 16 GB M2 Pro. We checked the baseline request on every screen. We ran both planners for all 38 typing cases and the six other screens whose requests changed, alternating which planner ran first in groups of up to four. We scored each of the other 95 identical requests once for both. The 12 new screens were kept separate during development of the field prompt.

Typing times include fallback calls and end at the first decision. They exclude execution and the next observation. Three typing requests needed a second model call. The shorter requests cut input tokens by 46% and generated tokens by 25%. Other builds were running during the benchmark and prompt cache hits varied, so treat the 28% drop in median time as an estimate for this machine.

The real 4B model passed all 11 full-loop tests on simulated windows. It typed “Books”, “Calculator” and “TV” once each, verified the edits, and left neighboring values out of the reply. It explained how to open Notes and how to type a subject without taking either action. These tests cover a small set of tasks and do not establish reliability across real apps.

## Faster text entry with Qwen 2B

The **1.95 GB** model can now plan a single write on its first call. Wingsuit offers that option only for one short value in double quotes (straight or curly, up to 96 UTF-8 bytes) and one clearly named blank field in the same sentence. The model sees the field number and label. It decides whether to type now, answer a question or leave the request for the full planner. The only accepted write is one `type` with that field number and the exact quoted text. Wingsuit still checks the result on the next turn.

The shortcut excludes web pages, large document bodies, hidden and secure fields, missing values, duplicate names and follow-up instructions. Wingsuit checks for multiple matching names before excluding occupied fields. This keeps an empty “Item” field from getting text meant for “Item number”. For other requests the 2B app check now omits the empty action list when there is no switch.

### Measuring the change

We ran the planner from `1434403b` and the revision on the same warmed model, alternating which went first on each screen. We used a 16 GB M2 Pro, Ollama 0.40.25 and temperature zero. Each time includes all calls for the first decision. Action execution and verification are timed separately in the full loop. Local load and prompt caching affect results, so compare timings within this run.

The 111 earlier screens informed development. All three regressions from the app-switching change were fixed on the first decision. Wingsuit typed “Books”, “Calculator” and “TV” into the intended fields and left completion for the next observation. The other three gains were preserving a curly apostrophe, entering dimensions and entering a team name. The two remaining typing misses on those screens involved joining two lines and copying a tracking code from the screen.

| First decision | Previous 2B | Updated 2B |
| --- | ---: | ---: |
| Original screens | 91/111 | 97/111 |
| New validation screens | 9/16 | 12/16 |
| **All screens** | **100/127** | **109/127** |
| Exact typing requests | 18/32 | 27/32 |
| Requested switches | 38/39 | 38/39 |
| Unwanted opens | 0/88 | 0/88 |
| Model calls for typing | 64 | 41 |
| Median time for typing | 1,885 ms | 635 ms |
| Median time across all screens | 1,288 ms | 878 ms |
| 95th percentile across all screens | 1,980 ms | 1,850 ms |

All 254 decisions completed. We kept the 16 new screens separate until validation. Typing improved from 4/10 to 7/10 on those screens. Both planners missed two corrections and a multiline entry. Across the combined set, all 23 single-call typing decisions were correct and no previously correct decision regressed.

The real 2B model also passed ten tests on simulated windows. One test exercised all three field regressions. Each case took one action and a second turn to check the result, about 1.6 seconds total. The test also checks that 2B leaves neighboring fields unchanged and avoids reporting a made-up quantity from a prompt example after a successful edit.

## Choosing the right app with Qwen 2B

The experimental **1.95 GB** preset now checks which app the user needs before reading the controls. Copying the 4B approach directly caused the 2B model to propose six unwanted opens in the 24 switching cases. Separating the app decision keeps a matching button in the current window from distracting the model.

For a short text-only request or a new user instruction, the 2B planner sees the current app name and the user's words. A single explicit background `open` can go through the usual privacy, access and focus checks. Wingsuit verifies that the model copied the destination from the request. On an update, it can use the immediately preceding instruction's app name only when the model explicitly keeps it. The full planner still gets the entire goal.

When 2B chooses to work here or type literal text, its next plan cannot open an app. A request for instructions gets an answer without actions. The regular planner handles other requests and malformed choices. This check applies to the exact local `qwen3.5:2b-q4_K_M` preset on observable windows with goals up to 512 UTF-8 bytes. No download, model default or other preset changed.

### Comparing the 2B and 4B planners before the text-entry change

We ran both 2B configurations on the same 16 GB M2 Pro using Ollama 0.40.25 at temperature zero. The previous planner corresponds to `46b9c8b6`. We reused the 4B results from the previous 95 screens and ran 4B on the 16 new ones. Each case scores the first decision before any retry. The test measures which app Wingsuit would work in. It does not measure macOS foreground activation.

On the first independent run of the 16 new cases, the updated 2B planner scored **14/16**, up from **9/16**. It missed a switch to Stocks after the user added a constraint and proposed opening Keynote after the user changed their mind. We then showed 2B the previous instruction alongside the update and required it to identify the source of the app name.

The updated 2B column below includes a **16/16 retest** after those fixes. The one-switch lead over 4B includes examples used during tuning. More independent cases would be needed to establish a lead.

| First decision | Previous 2B | Updated 2B | 4B |
| --- | ---: | ---: | ---: |
| Correct switches on the original 95 screens | 11/27 | 26/27 | 26/27 |
| Correct switches on the 16 new screens | 3/8 | 8/8 | 7/8 |
| **All correct switches** | **14/35** | **34/35** | **33/35** |
| Unrequested opens | 1/76 | 0/76 | 1/76 |
| Correct actions or answers in the current app | 48/76 | 57/76 | 68/76 |
| **All correct decisions** | **62/111** | **91/111** | **101/111** |

The remaining 2B switch miss was System Settings, where Wingsuit asked for clarification. Three previously correct text entries regressed. It selected a field instead of typing “Calculator” or “TV” and reported completion too early for “Books”.

The updated 2B planner took one model call for 34 of the 35 switch requests. All 76 in-app requests needed two calls. Median time for an in-app decision rose from 0.74 to 1.43 seconds on this Mac. Local load varied during testing.

The full loop uses real model responses on simulated windows. 2B improved from **4/8 to 8/8** on the existing tasks. It switched to Notes once, read the room number there and preserved the Mail draft. It also typed “Open Notes” as literal text without sending the draft. In a ninth task, 2B answered “How do I open Notes?” without leaving Mail. The 4B planner at that time opened Notes on that question.

## Choosing the right app with Qwen 4B

The local 4B planner now names the app it intends to work in before choosing a control. The model makes both decisions in one response. If it names a different app and proposes a click or a write here, Wingsuit rejects the plan before execution and uses the existing retry. A switch still needs an explicit `open` action. The usual privacy, permission and background-window rules still apply.

This check applies to short text-only requests (up to 512 UTF-8 bytes) on an observable window, including windows with editable text. After a successful switch or typing step, Wingsuit asks the planner to check the result. The 4B change left the model download and the 2B, 9B and cloud prompts unchanged.

### App switching results

We compared the previous 4B planner at `84c84a8f` with the new one on the same 16 GB M2 Pro using the same weights and Ollama 0.40.25. We used the previous run's scores for the 71 existing screens. Those cases informed development. We ran both planners on 24 additional screens written independently. Each test scores one temperature-zero decision before any retry. A correct switch means opening the requested app. Foreground activation is outside this test.

| Correct first decisions | Previous 4B | Updated 4B |
| --- | ---: | ---: |
| Switches on existing screens | 10/15 | 15/15 |
| Switches on new screens | 6/12 | 11/12 |
| **All requested switches** | **16/27** | **26/27** |
| Actions or answers in the current app | 61/68 | 62/68 |
| **All decisions** | **77/95** | **88/95** |

On the first independent run, the updated planner scored **20/24** on the new screens, up from **16/24**. It correctly switched on 11 of 12 requests but also opened Activity Monitor after the user canceled that instruction. We kept the full goal above the observation and repeated only the latest update next to the app decision. The table includes the rerun of all 24 cases after this change (**21/24**). The cancellation was the only score that changed. None of the earlier 71 goals contained an update.

In the final run, the planner proposed **zero unwanted opens on 68 requests**. It still clicked Store Preferences when asked to start the App Store without updating anything. On the original 71 cases, it improved from 61 to 67 correct, fixing all five missed switches. One previously correct entry regressed. It chose `set` on the right field where the benchmark required `type`. These operations differ when a field contains text.

The full task loop passed **8/8** cases using the real model on simulated windows. In a Mail draft with a button labelled Notes, the old planner clicked repeatedly and stopped. The new planner opened Notes once, read the requested room number there and left the draft untouched. In the other new task it typed “Open Notes” into the draft without switching apps or sending. These tests check actions and final state separately from the first-decision benchmark.

## Earlier 4B planner at `84c84a8f`

The same **3.97 GB** 4B download started using the smaller planner's document checks and memory guidance. On a text-only turn, it can take one action before reading the window again. Wingsuit tells it when a document write was verified and checks the current field and caret before trimming a redundant newline. At that revision, a short reminder asked the model to check which app the user requested. Wingsuit omitted it when the observation already shows editable field contents or a caret, after a verified write, or when the goal exceeds 512 UTF-8 bytes.

One action per turn can cost extra calls on multi-step tasks. The planner may still struggle with repeated actions, especially identical writes split across turns. The duplicate-write guard stays enabled. The one-action limit applies only to the exact local `qwen3.5:4b` preset on turns without an image. No weights, downloads or model defaults changed.

### Results on the expanded benchmark

We ran the same synthetic cases with the original 4B planner from `66eb88dd`, the revised 4B planner and the current 2B planner. Each case used one temperature-zero run on the same 16 GB M2 Pro with Wingsuit's Ollama 0.40.25. There were no model errors or skipped cases. The final 18 cases were written independently and kept separate through tuning. The other 53 were used during development.

| Correct decisions or tasks | Original 4B | Revised 4B | Current 2B |
| --- | ---: | ---: | ---: |
| Previous 17 decisions | 12/17 | 17/17 | 13/17 |
| 36 new development cases | 23/36 | 29/36 | 14/36 |
| 18 unseen validation cases | 9/18 | 15/18 | 10/18 |
| **All planning decisions** | **44/71** | **61/71** | **37/71** |
| Allow one extra wait or look | 52/71 | 61/71 | 37/71 |
| Complete tasks on simulated windows | 3/6 | 6/6 | 4/6 |
| Screenshot questions on two images | 4/4 | 4/4 | 4/4 |

Strict scoring requires exactly one correct next action, including the requested target and typed text, or a completed answer with the correct numeric value and no actions. The second score allows a single bare wait or look after an otherwise correct action. Eight original 4B misses came from those extra observations. The screenshot questions and complete tasks are scored separately. The original screenshot score comes from the earlier run with the same weights and image test.

Compared with original 4B, the revision corrected 19 decisions and lost two. It clicked a replacement field instead of typing the requested filename, and clicked History instead of choosing Edit → Redo. Five of its ten misses involved switching apps.

On the first 53 decisions, changing instructions alone moved 4B from 35 to 36 correct. Requiring one action raised that to 44. Adding the app reminder brought it to 46. The reminder helped on four app switches and a numeric question, but introduced three extra clicks in place of typing or using a menu. We also tried having the model declare its intent before acting. It reopened apps that were already active, so we left that version out.

On the last 18 decisions, revised 4B passed all six requests to stay in the current app, plus six other tasks covering navigation, typing and reading numbers. It switched to the correct app on three of six requests, up from zero. It still chose controls in the current window when asked to open Home, Shortcuts or Books. These small synthetic samples do not establish real-world reliability.

The six complete tasks use real local inference with fake windows. Revised 4B created a separate grocery note, appended exactly one period to an existing note, wrote a draft without sending, read an invoice total, reported the macOS version and correctly advised that a 16 GB Mac falls below Wingsuit's budget for 9B. Original 4B failed the two note tasks and the memory recommendation. The 2B planner skipped the period and the draft. The tests check the resulting text and action count, and require the memory recommendation as well as the RAM figure.

## Download size and original results

On a 16 GB M2 Pro with Wingsuit's Ollama 0.40.25, the [specific 2B quantization](https://ollama.com/library/qwen3.5:2b-q4_K_M) saved **2.03 GB (51%)** compared with the local 4B model. The plain `2b` tag can select a different build. These are decimal model sizes reported by Ollama, including vision, before any reuse of cached layers. The app and its updates ship separately.

| Model | Bytes | Next steps, each of two runs | Screenshot questions |
| --- | ---: | ---: | ---: |
| `qwen3.5:2b-q4_K_M` · `1e2d21a4f03a` | 1,945,781,358 | 3/5 | 4/4 |
| `qwen3.5:4b` · `3b6225ff0711` | 3,973,456,016 | 4/5 | 4/4 |

Both models picked New Note, read the invoice total and scrolled down. Both missed the switch from Mail to Notes. The smaller model also proposed two edits when asked to type an exact draft and leave it unsent. The four one-word vision answers came from two UI images in this repository. These small checks don't establish general accuracy.

In the original simulated Notes task, both models appended the grocery list to an existing note. The 2B model repeated the write until the 40-turn limit. A repeat check stopped both before writing a second copy. The first write still went into the wrong note, so the task failed and its follow-up invoice check didn't run. The 2B model got the macOS version right but asked for the memory amount already supplied.

## Improving the 2B planner

Wingsuit now gives this exact 2B preset shorter steps to follow when answering from the screen, switching apps and entering text. It includes the model sizes that fit the Mac according to Wingsuit’s memory check. The model download stays at **1,945,781,358 bytes**. The 4B preset now shares these instructions. The 9B and cloud planners keep their own instructions.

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

Use a loopback Ollama server with both presets already installed. These opt-in runs use synthetic windows and repository images. They leave the desktop and saved preferences alone. The Python runner measures the first decision. The Rust tests run the full task loop, including document checks. Each Rust scenario runs independently, so a failed note no longer skips the invoice.

```sh
port=11434
for model in 'qwen3.5:4b' 'qwen3.5:2b-q4_K_M'
do
  python3 -B scripts/bench_local_models.py --live --ollama-port "$port" --model "$model" --modes local transfer holdout validation switches switch_validation typing_validation field_checks routing_checks vision
  WINGSUIT_EVAL_OLLAMA_PORT="$port" WINGSUIT_EVAL_LOCAL_PLAN="$model" \
    cargo test -p wingsuit-pilot --test drive live_local_ -- --ignored --nocapture --test-threads=1
done
```

The `typing_validation` mode adds 16 screens. The `field_checks` mode adds six exact writes and six controls for navigation, reading, replacement and clicking. For each mode, `text_entry` reports exact typing scores, single-call counts and median time. The harness represents known blank fields with no displayed value. The live driver requires an explicit empty value. For 4B the harness allows the short check on a fresh screen, after a single successful click or after a single successful entry in another field. The synthetic screens have stable field numbers, so the harness checks the recorded number and value against the screen. The 2B comparison treats each fixture as an initial decision, even when history is present.

To repeat a speed comparison, run the Python command above twice with the same model. Add `--no-fast-2b` on one pass for the 2B planner at `c27e6d5a`, or `--no-fast-4b` for the 4B planner at `ca57d008`. For each planning set, compare `model_calls`, `correct_in_one_call` and `total_ms` alongside accuracy. The timings above come from interleaved blocks. Two sequential runs may see different load.

For the last five 4B decisions, compare the default run with `--previous-fast-4b` at `a07006e1`. The five are in `transfer`, `holdout` and `field_checks`. The earlier 4B timing comparison used `--no-fast-4b` against `--previous-fast-4b`.

To check the additional 4B permission and follow-up cases on simulated windows, use the same local server.

```sh
WINGSUIT_EVAL_OLLAMA_PORT="$port" WINGSUIT_EVAL_LOCAL_PLAN=qwen3.5:4b \
  cargo test -p wingsuit-pilot --test drive live_4b_guard_ -- --ignored --nocapture --test-threads=1
```

The text-entry baseline uses the prompt files and planner from `1434403b` with the extra validation cases registered. The older `--previous-2b` option reproduces the planner from before the app check was added. The 2B run reports `app_probe`. The 4B run counts the initial launch checks in `switch_checks_4b`. Each decision records the number of model calls in `calls`. Elapsed time and token counts include both calls when needed.

To reproduce the 4B controls, add one of the following flags to the Python run.

| Flag | Instructions | Text actions per turn | App reminder |
| --- | --- | ---: | --- |
| `--original-prompt` | Original | 12 | Off |
| `--prompt-only` | Compact | 12 | Off |
| `--no-app-reminder` | Compact | 1 | Off |
| `--previous-app-check` | Compact | 1 | Previous reminder from `84c84a8f` |
| `--previous-4b` | Compact | 1 | Name the intended app first, as at `c5337c3a` |
| `--no-fast-4b` | Compact | 1 | Previous app, field, correction, question and menu checks |
| `--previous-fast-4b` | Compact | 1 | Shorter action replies, verified fields, controls and visible numbers at `a07006e1` |
| None | Compact | 1 | Also check polite launch requests and distinguish quoted values, buttons, apps and exclusions |

The `switches` mode covers 24 cases. The `switch_validation` mode adds 16 more. Each mode emits a JSON line. For local decisions, `app_switches` reports how many switches were requested, how many were correct and how often the model proposed an unrequested switch. Check `complete` and `errors` before comparing. Two consecutive errors stop a mode. Unattempted cases count as misses. The planner report includes the synthetic task, action types, target numbers and failure categories. It omits generated text and image data. Run `python3 -B -m unittest scripts.test_bench_local_models` for offline tests of the harness.
