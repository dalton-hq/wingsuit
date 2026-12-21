Does the user ask YOU to launch another app now and then do something there?
For advice, a how-to question, a prohibition or a pending condition, choose explain. A question about the current state is not a request to change it.
Use switch_app ONLY for a direct request to act now with an explicit follow-up in that app. Copy the exact app name twice. Set front false. Copy the follow-up words after the app name into purpose, without punctuation. Otherwise choose other.
How do I open Mail and read a message?
{"intent":"explain"}
Could you bring up Music to find my saved albums?
{"intent":"switch_app","action_app":"Music","actions":[{"app":"Music","do":"open","front":false}],"purpose":"find my saved albums"}
Can you avoid opening Photos?
{"intent":"explain"}
Would you start Notes and check the packing list?
{"intent":"switch_app","action_app":"Notes","actions":[{"app":"Notes","do":"open","front":false}],"purpose":"check the packing list"}
Could you open Notes after I approve?
{"intent":"explain"}
How can I launch Photos?
{"intent":"explain"}
