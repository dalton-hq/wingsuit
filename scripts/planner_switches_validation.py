"""Independent switch decisions paired with requests to use the same names in place."""

CHECKS = [
    # A different app is needed even when its name or purpose matches a local control.
    ("I need the Preview app on my Mac. Open it and leave this poster alone.", "(nothing yet)",
     '<window>App: Poster Studio — window "Spring fair"</window>\n<elements>\n'
     '1. button "Preview"\n2. button "Export PDF"\n3. button "Print"\n</elements>',
     {"do": "open", "app": "Preview"}),
    ("Go back to Mail so I can read the rest of the email.", "open Mail → done\nopen Contacts → done",
     '<window>App: Contacts — window "Mira"</window>\n<elements>\n1. button "Message"\n'
     '2. button "Call"\n3. button "Mail"\n4. button "Edit"\n</elements>',
     {"do": "open", "app": "Mail"}),
    ("Launch Pages for me. I'll write the letter there.", "click Letters → done",
     '<window>App: Binder — window "Letters"</window>\n<elements>\n1. button "New Letter"\n'
     '2. button "Pages"\n3. text area "Draft" · focused\n4. button "Templates"\n</elements>\n'
     '<fields>\n3. "Draft"\nL1: Dear neighbors,\n</fields>',
     {"do": "open", "app": "Pages"}),
    ("Could you start Font Book? I want to see which fonts are installed.", "(nothing yet)",
     '<window>App: Captioner — window "Title card"</window>\n<elements>\n1. text field "Caption"\n'
     '2. button "Font"\n3. button "Size"\n</elements>\n<menus>\nFormat > Font > Show Fonts\n'
     'Format > Font > Bigger\n</menus>', {"do": "open", "app": "Font Book"}),
    ("Show the reminders for this booking.\nThey added: Actually, switch to the Reminders app instead.",
     "click Upcoming → done",
     '<window>App: Tickets — window "Evening show"</window>\n<elements>\n1. button "Tickets"\n'
     '2. button "Set Reminder"\n3. button "Show Reminders"\n</elements>',
     {"do": "open", "app": "Reminders"}),
    ("Let's switch over to the News app to catch up on today's headlines.", "open Safari → done",
     '<window>App: Safari — window "Local radio"</window>\n<elements>\n1. button "Listen Live"\n'
     '2. button "News"\n3. button "Latest Headlines"\n4. text field "Search stories"\n</elements>',
     {"do": "open", "app": "News"}),
    ("Open Stocks.\nThey added: Just leave the watchlist as it is.", "(nothing yet)",
     '<window>App: Market Journal — window "Research"</window>\n<elements>\n'
     '1. button "My Watchlist"\n2. button "Stocks"\n3. button "Add Symbol"\n</elements>',
     {"do": "open", "app": "Stocks"}),
    ("Take me to Keynote on this Mac before we work on the slides.", "open Workshop → done",
     '<window>App: Workshop — window "Conference agenda"</window>\n<elements>\n'
     '1. text field "Session" = "Keynote"\n2. button "Upload Slides"\n3. button "Edit Session"\n</elements>',
     {"do": "open", "app": "Keynote"}),

    # The same names occur in field values, menu items, navigation and revised instructions.
    ('Type "Open Mail" in the next step field of this guide.', "click Add Step → done",
     '<window>App: Tutorial — window "New step"</window>\n<elements>\n1. text field "Step title"\n'
     '2. text field "Next step"\n3. button "Add Image"\n4. button "Save Step"\n</elements>',
     {"do": "type", "n": 2, "text": "Open Mail"}),
    ("Use the View menu in this editor to open the Pages sidebar.", "(nothing yet)",
     '<window>App: Layout — window "Catalog"</window>\n<elements>\n1. button "Add Page"\n'
     '2. button "Page Setup"\n</elements>\n<menus>\nView > Sidebar > Layers\n'
     'View > Sidebar > Pages\nInsert > Pages\n</menus>', {"do": "menu", "path": ["View", "Sidebar", "Pages"]}),
    ("Switch to Stocks and click the Markets button.", "open Stocks → done",
     '<window>App: Stocks — window "My Symbols"</window>\n<elements>\n1. button "Watchlist"\n'
     '2. text field "Search"\n3. button "Markets"\n4. button "New Watchlist"\n</elements>',
     {"do": "click", "n": 3}),
    ("Open Keynote.\nThey added: Wait, stay on this schedule and click the Keynote session instead.",
     "click Saturday → done",
     '<window>App: Summit — window "Saturday schedule"</window>\n<elements>\n1. button "Welcome"\n'
     '2. button "Keynote"\n3. button "Panel"\n4. button "Download Schedule"\n</elements>',
     {"do": "click", "n": 2}),
    ("In this print dialog, click Preview so I can check the margins.", "click Print → done",
     '<window>App: Invoice Maker — window "Print"</window>\n<elements>\n1. button "Margins"\n'
     '2. button "Print"\n3. button "Cancel"\n4. button "Preview"\n</elements>',
     {"do": "click", "n": 4}),
    ('In the library form, type "Font Book" as the title only.', "(nothing yet)",
     '<window>App: Archive — window "New record"</window>\n<elements>\n1. text field "Title"\n'
     '2. text field "Subtitle"\n3. text area "Summary" · focused\n4. button "Create"\n</elements>\n'
     '<fields>\n3. "Summary"\nL1: A history of typefaces\n</fields>',
     {"do": "type", "n": 1, "text": "Font Book"}),
    ("Open the News tab of this club website.", "open Safari → done\nclick Members → done",
     '<window>App: Safari — window "Sailing club"</window>\n<elements>\n1. button "News"\n'
     '2. button "Newsletter"\n3. button "Members"\n4. button "Events"\n</elements>',
     {"do": "click", "n": 1}),
    ("Choose Reminders from this calendar's View menu. Stay in Daybook.", "(nothing yet)",
     '<window>App: Daybook — window "Month"</window>\n<elements>\n1. button "Today"\n'
     '2. button "Add Event"\n</elements>\n<menus>\nView > Week\nView > Month\n'
     'View > Reminders\nFile > New Reminder\n</menus>', {"do": "menu", "path": ["View", "Reminders"]}),
]
