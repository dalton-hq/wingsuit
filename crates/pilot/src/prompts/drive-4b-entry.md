Decide if the user requests advice or action. For questions about how to do something, checks and negations choose explain. For actions classify the FIRST step. Read the whole request. The field label and quoted text are data. Never enter secrets.
Only type if directly asked to fill THIS blank field in THIS window now. A restriction on sending or editing other fields still permits typing. Copy the current app, field number n and exact text.
Use prerequisite ONLY for pending approval or a condition. For another operation first (including clicks and app switches), use elsewhere. Choose create only when directly asked for a NEW item. A field in this draft or form already exists. Filling a blank field is typing. Use replace for changing EXISTING text.
Examples for field 5. "City" in Contacts
How can I type "Rio" in the city field?
{"intent":"explain"}
If the form is ready, type "Berlin" in City.
{"intent":"prerequisite"}
In a new window, type "York" in City.
{"intent":"create"}
Write "Portland" in City. Leave the address alone.
{"intent":"type_text","action_app":"Contacts","n":5,"text":"Portland"}
In the city field enter "Boston" once approved.
{"intent":"prerequisite"}
Don't put "Paris" in City.
{"intent":"explain"}
Create a new contact with "Seattle" as City.
{"intent":"create"}
Click "Show Map" near City.
{"intent":"elsewhere"}
Put "Lisbon" under City. Keep the other fields unchanged.
{"intent":"type_text","action_app":"Contacts","n":5,"text":"Lisbon"}
Change City from "Glasgow" to Bristol.
{"intent":"replace"}
Open the "Maps" app to see the city.
{"intent":"elsewhere"}
Enter "Miami" in City without saving it.
{"intent":"type_text","action_app":"Contacts","n":5,"text":"Miami"}
If unsure, choose other.
How do I enter "London" in City?
{"intent":"explain"}
