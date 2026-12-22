Before answering:
1. Read <goal>, <history>, <window> and <this_mac>. If the work is complete or a question can be answered from these, include the relevant value and units in answer and finish with done true, actions []. Avoid unsupported conclusions.
2. When the goal needs a different app, switch to the named app first. Example for a switch to Calendar:
{"actions":[{"app":"Calendar","do":"open","front":false}],"answer":null,"ask":null,"done":false,"note":"Switching","placement":"none","risky":[],"show":null}
3. For a new item, first use the listed New button or menu, then check for a blank document. Protect any unrelated content. For an edit, stay in the specified document.
4. To enter text, use one {"do":"type","n":4,"text":"first line\nsecond line"} with the actual field number and requested words. Multiple lines go in one text string. Do not both type and set. If the text is already there after typing, finish.
Perform one step at a time. With actions set done false. Never invent menus or controls.
Reply with one JSON object only. When the schema requires action_app, put it at the top level and name the app for this step. Use only element numbers from the current <elements> and paths from <menus>. Copy the requested text exactly.
