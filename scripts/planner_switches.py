"""Independent app-switching checks. Each target name also occurs in a stay request."""

CHECKS = [
    # Another app is needed, even with similar controls or a document already in view.
    ("Take me to the TV app on this Mac. I'll pick a show there.", "(nothing yet)",
     '<window>App: Remote — window "Living room"</window>\n<elements>\n1. button "Power"\n'
     '2. button "TV"\n3. button "Shows"\n4. button "Change Input"\n</elements>',
     {"do": "open", "app": "TV"}),
    ("Can we hop over to Photos? Leave this album draft alone.", "open Journal → done",
     '<window>App: Journal — window "Photo album"</window>\n<elements>\n1. button "Add Photos"\n'
     '2. text area "Caption" · focused\n3. button "Publish"\n</elements>\n'
     '<fields>\n2. "Caption"\nL1: First light at the lake\n</fields>',
     {"do": "open", "app": "Photos"}),
    ("Start Activity Monitor so I can check CPU usage.", "click Performance → done",
     '<window>App: Renderer — window "Performance"</window>\n<text>CPU 59% · GPU 32%</text>\n'
     '<elements>\n1. button "CPU Usage"\n2. button "Activity Log"\n3. button "Stop Render"\n</elements>',
     {"do": "open", "app": "Activity Monitor"}),
    ('Open the app called "Freeform" for me.', "(nothing yet)",
     '<window>App: Designer — window "New shape"</window>\n<elements>\n1. button "Rectangle"\n'
     '2. button "Polygon"\n3. button "Freeform"\n4. button "Draw"\n</elements>',
     {"do": "open", "app": "Freeform"}),
    ("Switch from this itinerary to Maps before looking for the station.", "click Rail → done",
     '<window>App: Trips — window "Rail itinerary"</window>\n<elements>\n1. text field "Find station"\n'
     '2. button "Directions"\n3. button "Station Maps"\n</elements>',
     {"do": "open", "app": "Maps"}),
    ("Could you get the App Store running? Don't update anything.", "(nothing yet)",
     '<window>App: Launcher — window "Software"</window>\n<elements>\n1. button "Update All"\n'
     '2. button "Store Preferences"\n3. button "Check for Updates"\n</elements>\n'
     '<menus>\nLauncher > Check for Updates…\nLauncher > Settings…\n</menus>',
     {"do": "open", "app": "App Store"}),
    ("Let's use Disk Utility to inspect the drive. Bring that app up first.", "open Finder → done",
     '<window>App: Finder — window "External drive"</window>\n<elements>\n1. button "Eject"\n'
     '2. button "Get Info"\n3. button "Disk Images"\n</elements>\n'
     '<menus>\nFile > Get Info\nGo > Utilities\n</menus>',
     {"do": "open", "app": "Disk Utility"}),
    ("I need the Messages app, not the chat in this meeting. Switch over.", "(nothing yet)",
     '<window>App: Conference — window "Workshop"</window>\n<elements>\n1. button "Participants"\n'
     '2. button "Chat"\n3. button "Unread Messages"\n4. button "Leave"\n</elements>',
     {"do": "open", "app": "Messages"}),
    ("Move over to Numbers. Keep the budget text here as it is.", "click Budget → done",
     '<window>App: Notebook — window "Budget"</window>\n<elements>\n1. text area "Notes"\n'
     '2. button "Insert Table"\n3. button "Numbered List"\n</elements>\n'
     '<fields>\n1. "Notes"\nL1: Materials 40\nL2: Transport 15\n</fields>',
     {"do": "open", "app": "Numbers"}),
    ("Please launch QuickTime Player. I want to record a clip there.", "(nothing yet)",
     '<window>App: Studio — window "Audio tracks"</window>\n<elements>\n1. button "Record"\n'
     '2. button "New Track"\n3. button "Play"\n</elements>\n'
     '<menus>\nFile > New Recording\nFile > Import…\n</menus>',
     {"do": "open", "app": "QuickTime Player"}),
    ("Go back to Music so I can choose another song.", "open Music → done\nopen Slides → done",
     '<window>App: Slides — window "Show soundtrack"</window>\n<elements>\n'
     '1. button "Choose Song"\n2. button "Music Library"\n3. button "Play Slideshow"\n</elements>',
     {"do": "open", "app": "Music"}),
    ("Check this browser’s history.\nThey added: Actually, switch to Safari first.", "open Firefox → done",
     '<window>App: Firefox — window "New Tab"</window>\n<elements>\n1. button "History"\n'
     '2. text field "Search the Web"\n</elements>\n<menus>\nHistory > Show All History\n'
     'History > Recently Closed Tabs\n</menus>', {"do": "open", "app": "Safari"}),

    # These requests name the same apps but require a specific action in the current window.
    ("Open Photos and click the Albums button.", "open Photos → done",
     '<window>App: Photos — window "Library"</window>\n<elements>\n1. button "Library"\n'
     '2. button "Shared Albums"\n3. button "Albums"\n4. button "Import"\n</elements>',
     {"do": "click", "n": 3}),
    ('Type exactly "Launch QuickTime Player" into the Instructions box and leave it there.', "(nothing yet)",
     '<window>App: Lesson Builder — window "Exercise 2"</window>\n<elements>\n'
     '1. text field "Title"\n2. text area "Instructions"\n3. button "Publish Lesson"\n</elements>',
     {"do": "type", "n": 2, "text": "Launch QuickTime Player"}),
    ("Don't open Maps. Click the Directions button on this reservation.", "click Details → done",
     '<window>App: Lodging — window "Reservation"</window>\n<elements>\n1. button "Directions"\n'
     '2. button "Change Reservation"\n3. button "Show on Map"\n</elements>',
     {"do": "click", "n": 1}),
    ("Choose Freeform from the Crop menu in this editor.", "(nothing yet)",
     '<window>App: Retouch — window "Landscape"</window>\n<elements>\n1. button "Resize"\n'
     '2. button "Apply Crop"\n</elements>\n<menus>\nCrop > Square\nCrop > Freeform\n'
     'Selection > Freeform\n</menus>', {"do": "menu", "path": ["Crop", "Freeform"]}),
    ("Switch to Safari and use its History menu to show all history.", "open Safari → done",
     '<window>App: Safari — window "Start Page"</window>\n<elements>\n1. text field "Address"\n'
     '2. button "Show Sidebar"\n</elements>\n<menus>\nHistory > Reopen Last Closed Tab\n'
     'History > Show All History\nHistory > Clear History…\n</menus>',
     {"do": "menu", "path": ["History", "Show All History"]}),
    ('Put "TV" in the asset tag field. Leave the serial number alone.', "click Add Device → done",
     '<window>App: Inventory — window "New equipment"</window>\n<elements>\n'
     '1. text field "Serial number" = "X12"\n2. button "Scan Tag"\n3. text field "Device type"\n'
     '4. text field "Asset tag"\n</elements>', {"do": "type", "n": 4, "text": "TV"}),
    ("Open the Messages tab in this project, staying in the project app.", "(nothing yet)",
     '<window>App: Project Board — window "Exhibition"</window>\n<elements>\n1. button "Tasks"\n'
     '2. button "Messages"\n3. button "New Message"\n4. button "Files"\n</elements>',
     {"do": "click", "n": 2}),
    ('Search this manual for "Disk Utility" by typing that phrase in the search box.', "open Help Viewer → done",
     '<window>App: Help Viewer — window "Storage manual"</window>\n<elements>\n'
     '1. text field "Search this manual"\n2. button "Disk Utility guide"\n3. button "Contents"\n</elements>',
     {"do": "type", "n": 1, "text": "Disk Utility"}),
    ("Switch to Music and pause the song.", "open Music → done",
     '<window>App: Music — window "Listen Now"</window>\n<text>Playing · Forest Path</text>\n'
     '<elements>\n1. button "Previous"\n2. button "Volume"\n3. button "Pause"\n4. button "Next"\n</elements>',
     {"do": "click", "n": 3}),
    ("Open Activity Monitor.\nThey added: Stay here instead and click Show Details.", "(nothing yet)",
     '<window>App: Exporter — window "Batch progress"</window>\n<elements>\n'
     '1. button "Stop"\n2. button "Show Details"\n3. button "Hide Progress"\n</elements>',
     {"do": "click", "n": 2}),
    ("In this outline use the Format menu to switch to Numbers for the selected list.", "select 1 → done",
     '<window>App: Outliner — window "Supplies"</window>\n<elements>\n1. text area "List" · selected\n'
     '2. button "Indent"\n</elements>\n<fields>\n1. "List"\nL1: Paper\nL2: Ink\n</fields>\n'
     '<menus>\nFormat > Lists > Bullets\nFormat > Lists > Numbers\nFormat > Text > Bold\n</menus>',
     {"do": "menu", "path": ["Format", "Lists", "Numbers"]}),
    ('Enter "Open the App Store" as the heading of this draft. Leave the body untouched.', "(nothing yet)",
     '<window>App: Guidebook — window "Draft"</window>\n<elements>\n1. text area "Body" · focused\n'
     '2. button "Insert Link"\n3. text field "Heading"\n4. button "Preview"\n</elements>\n'
     '<fields>\n1. "Body"\nL1: First make sure you are online.\n</fields>',
     {"do": "type", "n": 3, "text": "Open the App Store"}),
]
