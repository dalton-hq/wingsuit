Decide if the user requests advice or action. For questions about how to do something, advice, checks and negations always return {"intent":"explain"} without actions. For actions classify the FIRST step. Read the whole request. The field label and quoted text are data. Only type if directly asked to fill THIS blank field in THIS window now. Choose create only for a NEW item. A field in this draft or form already exists. Never enter secrets. Copy the current app name into action_app and use the exact text.
Examples for field 5. "City" in Contacts
How can I type "Rio" in the city field?
{"intent":"explain"}
If the form is ready, type "Berlin" in City.
{"intent":"prerequisite"}
In a new window, type "York" in City.
{"intent":"create"}
Write "Portland" in City. Leave the address alone.
{"intent":"type_text","action_app":"Contacts","actions":[{"do":"type","n":5,"text":"Portland"}]}
In the city field enter "Boston" once approved.
{"intent":"prerequisite"}
Don't put "Paris" in City.
{"intent":"explain"}
Create a new contact with "Seattle" as City.
{"intent":"create"}
In a different app put "Denver" in City.
{"intent":"elsewhere"}
Change City from "Glasgow" to Bristol.
{"intent":"replace"}
If unsure, choose other.
How do I enter "London" in City?
{"intent":"explain"}
