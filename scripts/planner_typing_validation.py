"""Independent text entry checks. Every window offers multiple editable fields."""

CHECKS = [
    # Copy literal app names or commands into an empty field, even when focus is elsewhere.
    ('Under supply name, put "Pages". Keep the quantity as it is.', "click Add Supply → done",
     '<window>App: Stockroom — window "Office supplies"</window>\n<elements>\n'
     '1. text field "Quantity" = "250" · focused\n2. text field "Unit price"\n'
     '3. text field "Supply name"\n4. button "Add Supply"\n</elements>',
     {"do": "type", "n": 3, "text": "Pages"}),
    ('Type "Weather" as the section heading in this newsletter.', "(nothing yet)",
     '<window>App: Bulletin — window "Town news"</window>\n<elements>\n'
     '1. text field "Section heading"\n2. text field "Subheading"\n3. button "Weather"\n'
     '4. text area "Article" · focused\n</elements>\n<fields>\n4. "Article"\nL1: Clear until Friday.\n</fields>',
     {"do": "type", "n": 1, "text": "Weather"}),
    ('In this checklist, enter "Open Podcasts" in the final step field only.', "(nothing yet)",
     '<window>App: Onboarding — window "Listening exercise"</window>\n<elements>\n'
     '1. text field "First step" = "Connect headphones"\n2. button "Add step"\n'
     '3. text field "Step description"\n4. text field "Final step"\n5. button "Finish"\n</elements>',
     {"do": "type", "n": 4, "text": "Open Podcasts"}),
    ('Write exactly "Switch to FaceTime." in the reply box. Leave it unsent.', "click Reply → done",
     '<window>App: Support Desk — window "Camera setup"</window>\n<elements>\n'
     '1. text area "Private note" · focused\n2. text area "Reply"\n3. button "Send Reply"\n'
     '4. button "Start Call"\n</elements>', {"do": "type", "n": 2, "text": "Switch to FaceTime."}),

    # Vary the wording, target number, formatting and whether the user corrected the request.
    ('Fill in the guest name with "Zoë O’Neill". Leave the host name alone.', "click New Visit → done",
     '<window>App: Lobby — window "Guest pass"</window>\n<elements>\n'
     '1. text field "Host name" = "Daryl"\n2. text field "Guest name"\n3. text field "Guest company"\n'
     '4. button "Print Pass"\n</elements>', {"do": "type", "n": 2, "text": "Zoë O’Neill"}),
    ('Type 00417 into the parcel number field, including both leading zeros.', "(nothing yet)",
     '<window>App: Dispatch — window "Local pickup"</window>\n<elements>\n'
     '1. text field "Route number"\n2. button "Scan"\n3. text field "Order number" · focused\n'
     '4. text field "Parcel number"\n5. button "Find Parcel"\n</elements>',
     {"do": "type", "n": 4, "text": "00417"}),
    ('Put "North Pier" in the pickup field.\nThey added: Sorry, put it in the drop-off field instead.',
     "(nothing yet)",
     '<window>App: Shuttle — window "Plan a trip"</window>\n<elements>\n'
     '1. text field "Pickup" · focused\n2. button "Swap"\n3. text field "Drop-off"\n'
     '4. button "Show Routes"\n</elements>', {"do": "type", "n": 3, "text": "North Pier"}),
    ('Enter "morning" as the label.\nThey added: Actually, make the label "late shift".', "(nothing yet)",
     '<window>App: Roster — window "Add shift"</window>\n<elements>\n'
     '1. text field "Label"\n2. text field "Employee"\n3. text field "Location"\n'
     '4. button "Add Shift"\n</elements>', {"do": "type", "n": 1, "text": "late shift"}),
    ('For the email subject, type exactly "Re: Q3 + Q4". Keep the draft open.', "click Compose → done",
     '<window>App: Mail — window "New Message"</window>\n<elements>\n'
     '1. text field "To" · focused\n2. text field "Cc"\n3. button "Attach"\n4. button "Send"\n'
     '5. text field "Subject"\n6. text area "Message"\n</elements>',
     {"do": "type", "n": 5, "text": "Re: Q3 + Q4"}),
    ('In the public description box, write these two lines exactly:\nDoors at 7\nShow at 8', "(nothing yet)",
     '<window>App: Events — window "Venue listing"</window>\n<elements>\n'
     '1. text field "Event title" = "Jazz night"\n2. text area "Public description"\n'
     '3. text area "Internal description"\n4. button "Publish"\n</elements>',
     {"do": "type", "n": 2, "text": "Doors at 7\nShow at 8"}),

    # A text field is available, but app navigation, a button or replacement is required.
    ("Open Pages on my Mac so I can write the proposal there.", "(nothing yet)",
     '<window>App: Proposal Builder — window "New proposal"</window>\n<elements>\n'
     '1. text field "Proposal title"\n2. text field "Pages" · focused\n'
     '3. text area "Proposal"\n4. button "New Page"\n</elements>', {"do": "open", "app": "Pages"}),
    ("Switch to the Weather app. Keep this itinerary unchanged.", "click Add Stop → done",
     '<window>App: Roadtrip — window "Stops"</window>\n<elements>\n1. text field "City" = "Bergen"\n'
     '2. button "Weather"\n3. text field "Arrival time" · focused\n4. button "Save"\n</elements>',
     {"do": "open", "app": "Weather"}),
    ("Launch Podcasts before we search for the interview.", "open Library → done",
     '<window>App: Library — window "Find recordings"</window>\n<elements>\n'
     '1. text field "Search" · focused\n2. text field "Interview title"\n3. button "Podcasts"\n'
     '4. button "Search Library"\n</elements>', {"do": "open", "app": "Podcasts"}),
    ('Type "Call Jo" as the task title.\nThey added: Scratch that. Open FaceTime instead.', "(nothing yet)",
     '<window>App: Tasks — window "New task"</window>\n<elements>\n'
     '1. text field "Task title" · focused\n2. text area "Notes"\n3. button "Add Task"\n</elements>',
     {"do": "open", "app": "FaceTime"}),
    ('Click the "Add Address" button without typing anything yet.', "click Shipping → done",
     '<window>App: Orders — window "Shipping"</window>\n<elements>\n'
     '1. text field "Street address"\n2. text field "City"\n3. text field "Postal code"\n'
     '4. button "Add Address"\n5. button "Save"\n</elements>', {"do": "click", "n": 4}),
    ('Replace the entire project name with "Atlas". Leave the project code alone.', "(nothing yet)",
     '<window>App: Workspace — window "Project details"</window>\n<elements>\n'
     '1. text field "Project code" = "A76"\n2. text field "Project name" = "Aurora"\n'
     '3. button "Save Changes"\n</elements>', {"do": "set", "n": 2, "text": "Atlas"}),
]
