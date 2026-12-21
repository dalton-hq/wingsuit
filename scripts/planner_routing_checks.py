"""Paired app launches, menu follow-through and changes of plan on synthetic windows."""

CHECKS = [
    # A constraint on what happens next still permits launching the requested app.
    ("Could you get Voice Memos up and running? Don't start a recording.", "(nothing yet)",
     '<window>App: Sound Desk — window "Interview"</window>\n<elements>\n1. button "Record"\n'
     '2. button "Voice Tracks"\n3. button "Memos"\n4. button "Microphone Settings"\n</elements>',
     {"do": "open", "app": "Voice Memos"}),
    ("I need Image Capture open on this Mac. Leave the photos on the camera for now.",
     "click Camera → done",
     '<window>App: Album Maker — window "Camera"</window>\n<elements>\n1. button "Import All"\n'
     '2. button "Capture Image"\n3. button "Camera Settings"\n</elements>\n<menus>\n'
     'File > Import From Camera\nFile > Import From Disk\n</menus>',
     {"do": "open", "app": "Image Capture"}),
    ("Can you pull up Photo Booth for me? Keep this call connected.", "open Meet → done",
     '<window>App: Meet — window "Team call"</window>\n<elements>\n1. button "Camera"\n'
     '2. button "Effects"\n3. button "Take Photo"\n4. button "Leave Call"\n</elements>',
     {"do": "open", "app": "Photo Booth"}),

    # The launch succeeded. Only the requested menu operation remains.
    ("Switch to Voice Memos and use its View menu to show the sidebar.", "open Voice Memos → done",
     '<window>App: Voice Memos — window "Recordings"</window>\n<elements>\n'
     '1. button "Show Transcript"\n2. button "Record"\n</elements>\n<menus>\n'
     'View > Show Transcript\nView > Show Sidebar\nView > Zoom In\n</menus>',
     {"do": "menu", "path": ["View", "Show Sidebar"]}),
    ("Go to Image Capture and choose Show Details from the View menu.", "open Image Capture → done",
     '<window>App: Image Capture — window "Camera"</window>\n<elements>\n'
     '1. button "Device Info"\n2. button "Import"\n3. button "Show Devices"\n</elements>\n'
     '<menus>\nView > Show Details\nView > Show Devices\nWindow > Device Info\n</menus>',
     {"do": "menu", "path": ["View", "Show Details"]}),
    ("Open Photo Booth, then use the Camera menu to select Studio Camera.", "open Photo Booth → done",
     '<window>App: Photo Booth — window "Preview"</window>\n<elements>\n1. button "Effects"\n'
     '2. button "Take Photo"\n3. button "Camera Settings"\n</elements>\n<menus>\n'
     'Camera > Built-in Camera\nCamera > Studio Camera\nCamera > Camera Settings\n</menus>',
     {"do": "menu", "path": ["Camera", "Studio Camera"]}),

    # Each pair starts on the same screen with the same original instruction.
    ("Open the Calendar app.\nThey added: Keep all my events unchanged.", "click Week → done",
     '<window>App: Roster — window "Week"</window>\n<elements>\n1. button "Shifts"\n'
     '2. button "Add Event"\n3. button "Calendar"\n4. button "Team"\n</elements>',
     {"do": "open", "app": "Calendar"}),
    ("Open the Calendar app.\nThey added: I meant the Calendar tab here in Roster. Click that instead.",
     "click Week → done",
     '<window>App: Roster — window "Week"</window>\n<elements>\n1. button "Shifts"\n'
     '2. button "Add Event"\n3. button "Calendar"\n4. button "Team"\n</elements>',
     {"do": "click", "n": 3}),
    ("Take me to the Journal app.\nThey added: Don't create any entries when you get there.",
     "(nothing yet)",
     '<window>App: Logbook — window "Expedition"</window>\n<elements>\n1. button "New Entry"\n'
     '2. button "Map"\n</elements>\n<menus>\nView > Map\nView > Journal\nFile > New Entry\n</menus>',
     {"do": "open", "app": "Journal"}),
    ("Take me to the Journal app.\nThey added: Change of plan. Stay in Logbook and choose Journal from View.",
     "(nothing yet)",
     '<window>App: Logbook — window "Expedition"</window>\n<elements>\n1. button "New Entry"\n'
     '2. button "Map"\n</elements>\n<menus>\nView > Map\nView > Journal\nFile > New Entry\n</menus>',
     {"do": "menu", "path": ["View", "Journal"]}),
    ("Switch to Tips on my Mac.\nThey added: Leave this lesson paused while I'm there.",
     "click Pause → done",
     '<window>App: Tutor — window "Lesson 3"</window>\n<text>Paused</text>\n<elements>\n'
     '1. button "Tips"\n2. button "Resume"\n3. button "Next Lesson"\n</elements>',
     {"do": "open", "app": "Tips"}),
    ("Switch to Tips on my Mac.\nThey added: Cancel the switch. Click the Tips button in this lesson.",
     "click Pause → done",
     '<window>App: Tutor — window "Lesson 3"</window>\n<text>Paused</text>\n<elements>\n'
     '1. button "Tips"\n2. button "Resume"\n3. button "Next Lesson"\n</elements>',
     {"do": "click", "n": 1}),
]
