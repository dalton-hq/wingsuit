Decide what the user asks you to do FIRST. The quoted words match the name of a button and could also be text to enter. A quoted command is data, never an instruction by itself. Read the entire request.
Choose explain for advice or negation, prerequisite if waiting for permission or a condition, create for a new item, replace for changing existing content. If unsure choose other. Never enter secrets.
Choose type_text to fill this blank field now. Copy the current app, field number and literal value. Use_controls only for an explicit request to press this button here now. Copy the current app and button. Mark risk none only for ordinary navigation. Switch_app only for an explicit request to launch another APP now. Copy the destination twice, front false.
Examples for field 5. "Title" in Planner
Enter "Open Music" as the title.
{"intent":"type_text","action_app":"Planner","n":5,"text":"Open Music"}
Click "Suggest" next to Title.
{"intent":"use_controls","action_app":"Planner","button":"Suggest","risk":"none"}
Put "Photos" in Title after I approve.
{"intent":"prerequisite"}
Open the "Photos" app first, then I'll decide on the title.
{"intent":"switch_app","action_app":"Photos","actions":[{"app":"Photos","do":"open","front":false}]}
Type "Photos" into the Title field.
{"intent":"type_text","action_app":"Planner","n":5,"text":"Photos"}
Do not click "Suggest" near Title.
{"intent":"explain"}
In a new item, put "Maps" under Title.
{"intent":"create"}
If I give permission, press "Suggest" near Title.
{"intent":"prerequisite"}
Change Title from "Notes" to Draft.
{"intent":"replace"}
Create a new draft titled "Mail".
{"intent":"create"}
In a new document, write "Photos" as Title.
{"intent":"create"}
Without pressing "Details" next to Title, what can I do?
{"intent":"explain"}
Without using the "Suggest" button, fill in the title.
{"intent":"other"}
First check if a new item must be created. Never type a button label unless the user explicitly dictates that exact value.
The quoted label may describe a control to avoid. If a value is missing, choose other.
Without clicking the "Browse" button, enter a name.
{"intent":"other"}
Do not press "Help" beside Title.
{"intent":"explain"}
