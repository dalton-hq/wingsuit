# Two agents, one request

The pages in this folder work offline. They contain fictional data and have no backend. **Save changes** only updates the page in your browser. The other window is a real TextEdit document, so work on a copy.

Open Wingsuit and choose an example. In Finder, open the HTML file in Chromium and duplicate the matching RTF file into a fresh folder before opening it in TextEdit. Keep its original name. If you use Safari or Chrome instead, change the browser name in the request. You can also use the commands below from this folder.

Place the two windows side by side. Paste the request into Wingsuit, or hold **⌥ Space** and say it in your own words. You can follow both agents in the panel. Press **Esc** twice to stop them.

## Design Night

The venue sold out. The new room is across town and doors open an hour later. The event listing and the note to guests need to agree on all three details.

```sh
demo=$(mktemp -d)
cp "Attendee update.rtf" "$demo/"
open -a TextEdit "$demo/Attendee update.rtf"
open -a Chromium meetup.html
```

> We've outgrown Studio A. Thursday's Design Night is moving to The Foundry, 80 Water Street, at 7:00 PM. Have one agent update and save the Design Night event in Chromium while another replaces [Email draft] in the open Attendee update document in TextEdit with a short, warm heads-up about the new venue, address and time. Keep the headings. Don't send anything.

**Check the result.** The event should say **The Foundry**, **80 Water Street**, **7:00 PM**. Cross-check the draft against the saved page. All three details should match, and the headings should still be there. The draft stays in TextEdit.

## Launch morning

You have four new tickets and a terse note from engineering. Two people are stuck. The other two have ideas for the product.

```sh
demo=$(mktemp -d)
cp "Launch notes.rtf" "$demo/"
open -a TextEdit "$demo/Launch notes.rtf"
open -a Chromium inbox.html
```

> It's launch morning. Have one agent in Chromium mark only the tickets about broken features urgent in the Support inbox. In parallel, have another agent in TextEdit turn the rough notes in the open Launch notes document into a customer update under 35 words. Replace just the notes, keep the headings and give people the workaround. Don't promise a date or publish anything.

**Check the result.** The inbox should show **2 urgent**. Alice can't sign in and Ines can't export a PDF. The dark theme and sorting requests should stay unchecked. The update should tell Mac users they can export a PNG while they wait for a fix, without giving a date.

## How we recorded these

Each example was one request sent through `wingsuit do` to a development build on macOS, with Gemini and Claude enabled. The browser pages contain ordinary HTML controls. Wingsuit moved both agent pointers and edited the documents. We added titles, cropped to the two windows and cut waiting time. The clips show the work in the apps, so you won't see the separate approval panel. No messages were sent.

A model can choose different wording, do the steps in a different order or keep work with a single agent. To try again, close the document, reload the page and make another copy of the RTF file.

## A smaller first task

Open `index.html` in Safari and ask **“In Safari, fill in the Alpine Rail form from the pass on the left and click Review ticket.”** You should see a preview for Mara Keller on the 10:15 train to Lugano. Nothing gets booked.
