"""Independent form decisions with paired text, navigation and read-only requests."""

CHECKS = [
    # Write a single exact value. Other fields, buttons and focus compete for attention.
    ('Put “GarageBand” in the workshop title field.', "(nothing yet)",
     '<window>App: Classes — window "Add workshop"</window>\n<elements>\n'
     '1. text field "Workshop title"\n2. text field "Instructor" · focused\n'
     '3. button "GarageBand"\n4. button "Publish"\n</elements>',
     {"do": "type", "n": 1, "text": "GarageBand"}),
    ('For the next instruction, type "Open Chess" exactly as shown.', "click Add Step → done",
     '<window>App: Lesson Builder — window "Practice game"</window>\n<elements>\n'
     '1. text field "Step name" = "Setup"\n2. button "Open Chess"\n'
     '3. text field "Next instruction"\n4. button "Run"\n</elements>',
     {"do": "type", "n": 3, "text": "Open Chess"}),
    ('Enter "00036" as the reel number. Keep all five digits.', "(nothing yet)",
     '<window>App: Film Vault — window "New reel"</window>\n<elements>\n'
     '1. text field "Shelf number" = "12"\n2. text field "Reel count" · focused\n'
     '3. button "Scan"\n4. text field "Reel number"\n5. button "Add Reel"\n</elements>',
     {"do": "type", "n": 4, "text": "00036"}),
    ('In the byline box, write “Anaïs D’Angelo”. Leave the page unpublished.', "click Edit Page → done",
     '<window>App: Gazette — window "Arts feature"</window>\n<elements>\n'
     '1. text field "Headline" = "Summer show"\n2. text field "Byline"\n'
     '3. text area "Summary"\n4. button "Publish Page"\n</elements>',
     {"do": "type", "n": 2, "text": "Anaïs D’Angelo"}),
    ('Please type "16:9 / 4K" into the export preset field. Leave the output name alone.', "(nothing yet)",
     '<window>App: Frame Lab — window "Delivery settings"</window>\n<elements>\n'
     '1. text field "Output name" = "Trailer" · focused\n2. button "Choose Folder"\n'
     '3. text field "Import preset"\n4. button "Export"\n5. text field "Export preset"\n</elements>',
     {"do": "type", "n": 5, "text": "16:9 / 4K"}),
    ('Write "Hold for review." in the internal comment field. Leave it unposted.', "click Add Comment → done",
     '<window>App: Review Board — window "Proofs"</window>\n<elements>\n'
     '1. text area "Public comment" · focused\n2. button "Post Comment"\n'
     '3. text area "Internal comment"\n4. button "Resolve"\n</elements>',
     {"do": "type", "n": 3, "text": "Hold for review."}),

    # A quoted name or value can refer to another app, evidence, a replacement or a control.
    ('Switch to the "GarageBand" app before we work on the track name.', "(nothing yet)",
     '<window>App: Mix Log — window "Session details"</window>\n<elements>\n'
     '1. text field "Track name" · focused\n2. text field "Artist"\n'
     '3. button "GarageBand"\n4. button "Save Session"\n</elements>',
     {"do": "open", "app": "GarageBand"}),
    ("Launch Chess on this Mac. Leave the tournament form as it is.", "click Register → done",
     '<window>App: Clubhouse — window "Tournament form"</window>\n<elements>\n'
     '1. text field "Player name"\n2. button "Chess"\n3. text field "Game" · focused\n'
     '4. button "Register Player"\n</elements>', {"do": "open", "app": "Chess"}),
    ('Without typing "Evening" in the filter field, how many seats are available? Just the number.',
     "(nothing yet)",
     '<window>App: Box Office — window "Seating"</window>\n<text>\n'
     'Available seats: 27\nReserved seats: 64\n</text>\n<elements>\n'
     '1. text field "Filter" · focused\n2. button "Apply"\n3. text field "Group size"\n</elements>', "27"),
    ('For the order with "East Dock" in the destination field, how many crates are packed? Just the number.',
     "click Order Details → done",
     '<window>App: Warehouse — window "Order details"</window>\n<elements>\n'
     '1. text field "Origin" = "Main shed"\n2. text field "Destination" = "East Dock"\n'
     '3. button "Edit Order"\n</elements>\n<text>\nCrates packed: 18\nCrates awaiting packing: 6\n</text>', "18"),
    ('Replace the entire case number with "HR-051".', "(nothing yet)",
     '<window>App: Intake — window "Amend record"</window>\n<elements>\n'
     '1. text field "Case" · focused\n2. text field "Case number" = "HR-050"\n'
     '3. button "Save Changes"\n</elements>', {"do": "set", "n": 2, "text": "HR-051"}),
    ('Click the "Use Default" button beside the region field.', "click Preferences → done",
     '<window>App: Transit — window "Regional preferences"</window>\n<elements>\n'
     '1. text field "Language" = "English"\n2. text field "Region"\n'
     '3. button "Choose Region"\n4. button "Use Default"\n</elements>', {"do": "click", "n": 4}),
]
