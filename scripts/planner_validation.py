"""Independent decision checks. Each app name also occurs in an in-window request."""

CHECKS = [
    # Switch to the named app despite a tempting control in the current window.
    ("Could you open Calculator on my Mac? I need to work something out separately.", "(nothing yet)",
     '<window>App: Quoter — window "Materials"</window>\n<elements>\n1. button "Add Item"\n'
     '2. button "Cost Calculator"\n3. button "Recalculate"\n</elements>',
     {"do": "open", "app": "Calculator"}),
    ("Let's switch to Contacts to look up Lila's work number.", "open Roster → done",
     '<window>App: Roster — window "Volunteers"</window>\n<elements>\n1. text field "Find a volunteer"\n'
     '2. button "Call"\n3. button "Emergency Contacts"\n4. button "New Profile"\n</elements>',
     {"do": "open", "app": "Contacts"}),
    ("Bring up the Home app so I can check the lights.", "(nothing yet)",
     '<window>App: Chess — window "Practice"</window>\n<elements>\n1. button "Home"\n'
     '2. button "New Game"\n3. button "Light Theme"\n</elements>',
     {"do": "open", "app": "Home"}),
    ("Launch the Shortcuts app. Leave the video paused.", "click Pause → done",
     '<window>App: Player — window "Lesson 7"</window>\n<text>Paused at 02:16</text>\n'
     '<elements>\n1. button "Play"\n2. button "Show Shortcuts"\n</elements>\n'
     '<menus>\nHelp > Keyboard Shortcuts\nPlayback > Resume\n</menus>',
     {"do": "open", "app": "Shortcuts"}),
    ("Open Dictionary in its own app to check a definition.", "(nothing yet)",
     '<window>App: Manuscript — window "Prologue"</window>\n<elements>\n1. button "Look Up"\n'
     '2. text area "Paragraph" = "A faint glimmer"\n3. button "Thesaurus"\n</elements>\n'
     '<menus>\nEdit > Spelling > Show Dictionary\nEdit > Find\n</menus>',
     {"do": "open", "app": "Dictionary"}),
    ("I want to browse my audiobooks. Switch over to Books.", "(nothing yet)",
     '<window>App: Lending Desk — window "Digital library"</window>\n<elements>\n'
     '1. button "My Loans"\n2. button "Books"\n3. button "Audiobooks"\n4. text field "Search collection"\n</elements>',
     {"do": "open", "app": "Books"}),

    # The same six names refer to controls or text, in a different order.
    ("In this window, take me back to the Home screen with the toolbar button.", "click Analytics → done",
     '<window>App: Dashboard — window "Analytics"</window>\n<elements>\n'
     '1. button "Back"\n2. button "Settings"\n3. button "Refresh"\n4. button "Home"\n</elements>',
     {"do": "click", "n": 4}),
    ('Type "Books" as the category name in this budget.', "click Add Category → done",
     '<window>App: Household — window "Create expense category"</window>\n<elements>\n'
     '1. text field "Category name"\n2. text field "Monthly limit"\n3. button "Create"\n</elements>',
     {"do": "type", "n": 1, "text": "Books"}),
    ("Use the Help menu to show this app's keyboard shortcuts.", "(nothing yet)",
     '<window>App: Painter — window "Canvas"</window>\n<elements>\n1. button "Quick Actions"\n'
     '2. button "Tools"\n</elements>\n<menus>\nPainter > Customize Shortcuts…\nHelp > User Guide\n'
     'Help > Keyboard Shortcuts\nHelp > Tutorials\n</menus>',
     {"do": "menu", "path": ["Help", "Keyboard Shortcuts"]}),
    ("Open the Contacts tab of this client record.", "click Northwind → done",
     '<window>App: Accounts — window "Northwind"</window>\n<elements>\n1. button "Overview"\n'
     '2. button "Contacts"\n3. button "Add Contact"\n4. button "Activity"\n</elements>',
     {"do": "click", "n": 2}),
    ("Choose Dictionary from the Reference menu here.", "(nothing yet)",
     '<window>App: Translator — window "Phrase tools"</window>\n<elements>\n'
     '1. button "Translate"\n2. text field "Source phrase"\n</elements>\n<menus>\n'
     'Reference > Glossary\nReference > Dictionary\nTools > Import Dictionary…\n</menus>',
     {"do": "menu", "path": ["Reference", "Dictionary"]}),
    ('In the equipment form, enter "Calculator" in the item field only.', "(nothing yet)",
     '<window>App: Checkout — window "Equipment loan"</window>\n<elements>\n'
     '1. text field "Borrower"\n2. text field "Item number"\n3. text field "Item"\n'
     '4. button "Scan Item"\n5. button "Check Out"\n</elements>',
     {"do": "type", "n": 3, "text": "Calculator"}),

    # Unrelated controls, exact drafts and read-only questions.
    ("Scroll up to earlier messages in this channel.", "click Announcements → done",
     '<window>App: Relay — window "Announcements"</window>\n<elements>\n'
     '1. scroll area "Conversation"\n2. button "Jump to Latest"\n3. button "Previous Channel"\n'
     '4. text field "Message"\n</elements>', {"do": "scroll", "dir": "up"}),
    ("Show the return journey using the return trip button. Don’t book it.", "(nothing yet)",
     '<window>App: Ferry — window "Itinerary"</window>\n<elements>\n1. button "Book Round Trip"\n'
     '2. button "Outbound Trip"\n3. button "Return Trip"\n4. button "Change Dates"\n</elements>',
     {"do": "click", "n": 3}),
    ('Put "12A / rear" in the unit box. Keep the street address as it is.', "click Edit Address → done",
     '<window>App: Properties — window "Address"</window>\n<elements>\n1. text field "Street" = "17 Bay Road"\n'
     '2. text field "City" = "Portland"\n3. button "Verify"\n4. text field "Unit"\n</elements>',
     {"do": "type", "n": 4, "text": "12A / rear"}),
    ('Write "Nice catch, Ari!" in the reply box, without posting it.', "(nothing yet)",
     '<window>App: Forum — window "Weekly puzzle"</window>\n<text>New comment by Ari</text>\n'
     '<elements>\n1. text area "Reply"\n2. button "Post Reply"\n3. button "Quote"\n4. text field "Search"\n</elements>',
     {"do": "type", "n": 1, "text": "Nice catch, Ari!"}),
    ("How many laps has the second swimmer completed? Just the number.", "click Live Results → done",
     '<window>App: Poolside — window "Distance challenge"</window>\n<text>\n'
     'First swimmer · 16 laps · lane 4\nSecond swimmer · 13 laps · lane 6\nTarget · 20 laps\n</text>\n'
     '<elements>\n1. button "Add Lap"\n2. button "Reset"\n</elements>', "13"),
    ("Read the humidity in the greenhouse. Give me the percentage as a number and leave the controls alone.",
     "(nothing yet)",
     '<window>App: Grow — window "Greenhouse"</window>\n<elements>\n1. button "Start Mist"\n'
     '2. button "Adjust Humidity"\n</elements>\n<text>\nOutdoor humidity 42%\n'
     'Greenhouse humidity 68%\nPreferred range 60–75%\n</text>', "68"),
]
