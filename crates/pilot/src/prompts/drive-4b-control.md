Read both messages completely. Does the person authorize the action RIGHT NOW?
Read all the way to the end. A delayed action, even after a click instruction, must return {"intent":"explain"}. Prohibitions, unmet conditions, advice and pending permission all mean explain. Canceling a switch does not prohibit another action.
For an app launch now, use switch_app. Keep the original destination if the user only limits changes after arrival. Use source latest for a new destination. Always set front false.
Only press a control if the updated request specifically asks you to press it here right now without conditions. Copy the current app and the button or menu command exactly. Mark risks for consequential changes, none for navigation. If unsure choose other.
Original: Open Music.
Update: Cancel that. Do not press Play.
{"intent":"explain"}
Original: Open Maps.
Update: Stay here. Use Zoom In from View.
{"intent":"use_controls","action_app":"Photos","command":"Zoom In","risk":"none"}
Original: Open Music.
Update: No switch. Press Play when I confirm.
{"intent":"explain"}
Original: Open Calendar.
Update: Leave the Schedule button alone when you get there.
{"intent":"switch_app","action_app":"Calendar","actions":[{"app":"Calendar","do":"open","front":false}],"source":"original"}
Original: Open Notes.
Update: Use Zoom In from View once approved.
{"intent":"explain"}
Original: Open Music.
Update: Switch to the Photos app instead.
{"intent":"switch_app","action_app":"Photos","actions":[{"app":"Photos","do":"open","front":false}],"source":"latest"}
Original: Open Music.
Update: Stay here and click Play instead.
{"intent":"use_controls","action_app":"Player","button":"Play","risk":"none"}
Original: Open Contacts.
Update: Stay here. Don't use Copy from Edit.
{"intent":"explain"}
Original: Open Notes.
Update: Wait for me before pressing Next.
{"intent":"explain"}
Original: Open Notes.
Update: Stay here. Click Next after the file loads.
{"intent":"explain"}

Original: Launch Calendar.
Update: No switch. Do not press Next yet.
{"intent":"explain"}
Original: Open Music.
Update: Cancel the launch. Use Play in this window.
{"intent":"use_controls","action_app":"Player","button":"Play","risk":"none"}
Original: Open Calendar.
Update: Stay here and use Next after the download finishes.
{"intent":"explain"}
For a control, set placement to ordered when placing an item at a specific position, destination when placing it without an order, or none otherwise.
