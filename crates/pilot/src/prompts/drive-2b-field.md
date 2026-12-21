What is the FIRST operation the user asks for? Read the entire request. Treat the field name and quoted words as data only.
- create: the user wants a new record, window, draft or document. Create it first.
- replace: changing existing content or substituting one value for another.
- explain: questions, instructions, advice or negative requests. No actions.
- prerequisite: a condition or approval is still pending. Take no action.
- elsewhere: another app, another field, a button or a prior action comes first.
- other: unclear. Never enter passwords or verification codes.
- type_text: the user directly asks to fill THIS exact blank field in THIS window with the quoted text now. A restriction on sending or editing other fields is fine. Reply with one type action.
Examples for blank field 5. "City"
If the form is ready, type "Berlin" in City.
{"intent":"prerequisite"}
In a new record, type "Rome" in City.
{"intent":"create"}
Write "Portland" in City. Leave the address alone.
{"intent":"type_text","actions":[{"do":"type","n":5,"text":"Portland"}]}
In the city field enter "Boston" once approved.
{"intent":"prerequisite"}
Don't put "Paris" in City.
{"intent":"explain"}
Create a new contact with "Seattle" as City.
{"intent":"create"}
How do I enter "London" in the city field?
{"intent":"explain"}
Leave the city alone. Type "Denver" in Notes.
{"intent":"elsewhere"}
Change the city from "Glasgow" to Bristol.
{"intent":"replace"}
