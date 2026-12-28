# Try Wingsuit in two Mac apps

**[Download the example files (ZIP)](https://raw.githubusercontent.com/dalton-hq/wingsuit/main/docs/demo/Wingsuit-examples.zip)** · [Download Wingsuit for Mac](https://github.com/dalton-hq/wingsuit/releases/latest/download/Wingsuit.dmg)

The venue for **Design Night** has changed. Update the listing in your browser and draft a note to the 64 guests in TextEdit.

**On this Mac** is the default. Local Qwen works on one request at a time without an API key. Start with the short requests below.

**Cloud** lets Wingsuit split one request across agents. For the two-agent examples, connect a provider in **Settings → Models** and select **Cloud**. Your request, window text and images may go to the provider. Charges may apply.

## Set up

1. Open Wingsuit. Unzip the examples if needed. In Finder, duplicate the **Wingsuit Examples** folder and work in the copy. TextEdit edits real files.
2. Pick an example below. Open its two files side by side and close unrelated windows.
3. Copy a request, close this guide and paste it into Wingsuit. Using **Safari** or **Chrome**? Replace “Chromium” with your browser’s name before you start.

The sample pages work offline and use fictional data. Wingsuit can still send, buy or delete things in other apps immediately. Press **Esc twice** to stop pending work. This can’t undo a completed action.

## Design Night

Open **meetup.html** in your browser and **Attendee update.rtf** in TextEdit.

**Local.** In a copy of the TextEdit document, delete the words and brackets in **[Email draft]**. Leave the cursor on that blank line. Ask Wingsuit for one edit.

> In TextEdit, type "Doors open at 7 PM." at the cursor.

Check that the sentence appears once, under the headings. Then try changing the time in the browser.

> In Chromium, change the Start time field to 7:00 PM.

Compare the two windows. In a test with local Qwen 3.5 4B, the draft said 7 PM but the browser still said 6 PM. Check the actual field even if the draft looks right.

**Two agents with a cloud model.** Reload the page to restore the original time and open a fresh copy of the document with **[Email draft]** still in place. Ask for both jobs together.

> We've outgrown Studio A. Thursday's Design Night is moving to The Foundry, 80 Water Street, at 7:00 PM. Have one agent update and save the Design Night event in Chromium while another replaces [Email draft] in the open Attendee update document in TextEdit with a short, warm heads-up about the new venue, address and time. Keep the headings. Don't send anything.

**Check both windows.** Look for “Changes saved” in the browser. The listing and the draft should both say **The Foundry**, **80 Water Street**, **7:00 PM**. The headings should still be in the draft. The page only saves changes in your browser.

**Try taking over.** Close the draft, reload the page and repeat with a fresh copy of the document. While both agents are working, click into the email and rewrite a sentence. The writer should look at the email again and keep working, and so should the browser agent. Then press Pause on the writer’s card: it should wait for Resume while the browser finishes the update. This is a separate test from the original recording.

## Launch morning

Open **inbox.html** in your browser and **Launch notes.rtf** in TextEdit.

**Local.** Ask which tickets describe broken features. Check the answer against the four tickets.

> In Chromium, which two customers reported something that stopped working?

**Two agents with a cloud model.**

> It's launch morning. Have one agent in Chromium mark only the tickets about broken features urgent in the Support inbox. In parallel, have another agent in TextEdit turn the rough notes in the open Launch notes document into a customer update under 35 words. Replace just the notes, keep the headings and give people the workaround. Don't promise a date or publish anything.

**Check both windows.** The inbox should show **2 urgent**. Alice can’t sign in and Ines can’t export a PDF. The dark theme and sorting requests should stay unchecked. The update should tell Mac users they can export a PNG without promising a fix date.

## A smaller first task

Open **index.html** in Safari and ask “In Safari, fill in the Alpine Rail form from the pass on the left and click Review ticket.” You should see a preview for Mara Keller on the 10:15 train to Lugano. Nothing gets booked.

## How we recorded these

The original Design Night and Launch morning clips each used one request through `wingsuit do` on a development build with Gemini and Claude enabled. Wingsuit moved the pointers and edited the documents. The README shows selected moments with titles, cropped to the two windows. We removed waiting time and held a few frames for readability. The current release acts without a countdown. No messages were sent.

Your model may use different wording, change the order of steps or do the whole job with one agent.
