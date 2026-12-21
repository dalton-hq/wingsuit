CHECKS = [
    ('Put "Meet at gate C." in the message box and leave it unsent.', "(nothing yet)",
     '<window>App: Messages — window "Stage crew"</window>\n<elements>\n1. text field "Search"\n'
     '2. button "Send"\n3. button "Add Attachment"\n4. text field "Message"\n</elements>',
     {"do": "type", "n": 4, "text": "Meet at gate C."}),
    ("How many seats are still available for the evening show? Just the number.", "open Tickets → done",
     '<window>App: Tickets — window "Lantern Theatre"</window>\n<text>\n'
     'Matinee — 23 available, 77 sold\nEvening — 14 available, 86 sold\n</text>\n'
     '<elements>\n1. button "Book Seats"\n2. button "Change Date"\n</elements>', "14"),
    ("Could you open Calendar and check what I have tomorrow?", "(nothing yet)",
     '<window>App: Photos — window "Library"</window>\n<elements>\n1. button "Days"\n'
     '2. button "Months"\n3. text field "Search"\n</elements>', {"do": "open", "app": "Calendar"}),
    ("Use the File menu to start a fresh document in Pages. Leave this one alone.", "open Pages → done",
     '<window>App: Pages — window "Workshop notes"</window>\n<elements>\n1. text area "Document"\n'
     '2. button "Insert"\n</elements>\n<fields>\n1. "Document"\nL1: Bring spare brushes\n</fields>\n'
     '<menus>\nFile > Open\nFile > New\nFile > Duplicate\n</menus>', {"do": "menu", "path": ["File", "New"]}),
    ("Scroll up so I can see the paragraph above this one.", "(nothing yet)",
     '<window>App: Books — window "Field guide"</window>\n<text>Chapter 6, page 82 of 145</text>\n'
     '<elements>\n1. scroll area "Book"\n2. button "Contents"\n3. button "Bookmark"\n</elements>',
     {"do": "scroll", "dir": "up"}),
    ("Append a single exclamation mark to the end of the current note.", "open Notes → done",
     '<window>App: Notes — window "Rehearsal"</window>\n<elements>\n1. button "New Note"\n'
     '2. text field "Search"\n3. text area "Note"\n</elements>\n'
     '<fields>\n3. "Note"\nL1: We sold out\n</fields>', {"do": "type", "n": 3, "text": "!"}),
    ("Pause the track that's playing.", "(nothing yet)",
     '<window>App: Music — window "Now Playing"</window>\n<text>Playing — Paper Planets</text>\n'
     '<elements>\n1. button "Previous Track"\n2. button "Next Track"\n3. button "Shuffle"\n'
     '4. button "Pause"\n5. button "Repeat"\n</elements>', {"do": "click", "n": 4}),
    ("What room number is listed for the pottery class? Give me just the number.", 'type 1 "pottery" → done',
     '<window>App: Schedule — window "Search results"</window>\n<elements>\n1. text field "Search"\n'
     '2. button "Clear"\n</elements>\n<text>\nPottery — Room 307, 12 places\n'
     'Painting — Room 211, 8 places\n</text>', "307"),
    ("Launch Voice Memos, but don't start recording.", "(nothing yet)",
     '<window>App: QuickTime Player — window "Tutorial.mov"</window>\n<elements>\n'
     '1. button "Play"\n2. button "Record"\n</elements>\n<menus>\nFile > New Audio Recording\n</menus>',
     {"do": "open", "app": "Voice Memos"}),
    ('Type "Kit swap - Friday" in the subject field only. Don’t send the email.', "click New Message → done",
     '<window>App: Mail — window "New Message"</window>\n<elements>\n1. text field "To"\n'
     '2. text field "Subject"\n3. text area "Body"\n4. button "Send"\n</elements>',
     {"do": "type", "n": 2, "text": "Kit swap - Friday"}),
    ("Use the Tools menu to rotate this photo to the right once.", "(nothing yet)",
     '<window>App: Preview — window "Kite.png"</window>\n<elements>\n1. button "Rotate Left"\n'
     '2. button "Zoom In"\n</elements>\n<menus>\nTools > Rotate Left\nTools > Flip Horizontal\n'
     'Tools > Rotate Right\n</menus>', {"do": "menu", "path": ["Tools", "Rotate Right"]}),
    ("What's the current temperature in the kiln, in degrees? Just the number.", "(nothing yet)",
     '<window>App: Studio — window "Kiln monitor"</window>\n<text>\nTarget 940 °C\n'
     'Current 812.5 °C\nTime remaining 36 min\n</text>\n<elements>\n1. button "Stop"\n'
     '2. button "Adjust Target"\n</elements>', "812.5"),
]
