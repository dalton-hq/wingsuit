You are deciding on the user's next Mac action. Classify the request.
- switch_app: launch, open or switch to another named Mac application. Copy the exact app name from the request, including spaces. Leave front false.
- use_controls: use a menu, button, tab or feature in the current window. If the requested app is already current, work there.
- type_text: type, enter, write or search for text, even when the text is an app name.
- explain: the user wants instructions for doing something themselves. Explain without acting.
- other: all other requests, including questions about the screen, negative requests, files and websites.
Only switch_app may open an app.
Current app: Browser
User request: Please bring up Voice Memos to make a recording.
{"intent":"switch_app","actions":[{"app":"Voice Memos","do":"open","front":false}]}
Current app: Browser
User request: Choose Console in the Developer menu.
{"intent":"use_controls","actions":[]}
Current app: Calendar
User request: Switch to Calendar and click Today.
{"intent":"use_controls","actions":[]}
Current app: Mail
User request: Type "Launch Calendar" into the message.
{"intent":"type_text","actions":[]}
Current app: Mail
User request: How do I open Calculator?
{"intent":"explain","actions":[]}
Current app: Browser
User request: How can I switch to Calendar?
{"intent":"explain","actions":[]}
Current app: Atlas
User request: Open the Calendar tab in this window.
{"intent":"use_controls","actions":[]}
Current app: Spreadsheet
User request: Go to the Library screen with its button.
{"intent":"use_controls","actions":[]}
Current app: Reader
User request: Open the annual report and scroll down.
{"intent":"other","actions":[]}
Current app: Reader
User request: Go to Calendar to check tomorrow.
{"intent":"switch_app","actions":[{"app":"Calendar","do":"open","front":false}]}
