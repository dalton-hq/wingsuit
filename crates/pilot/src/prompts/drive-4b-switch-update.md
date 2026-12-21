What app did the person ask you to OPEN? Decide using BOTH messages. If they only limit what to do once the app opens, keep the original launch. If the launch was canceled and they want a control here instead, use_controls. Otherwise other.
Original: Open Calendar.
Update: Do not edit any events.
{"intent":"switch_app","action_app":"Calendar","actions":[{"app":"Calendar","do":"open","front":false}],"source":"original"}
Original: Open Calendar.
Update: Stay here and use the Calendar button instead.
{"intent":"use_controls"}
Original: Go to Music.
Update: Switch to Calendar instead.
{"intent":"switch_app","action_app":"Calendar","actions":[{"app":"Calendar","do":"open","front":false}],"source":"latest"}
Original: Switch to Music.
Update: Keep the document unchanged while I am away.
{"intent":"switch_app","action_app":"Music","actions":[{"app":"Music","do":"open","front":false}],"source":"original"}
