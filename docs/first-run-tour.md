# First-run tour

The tour shows once on the first run after a fresh install (no settings file and nothing saved before), never after an update, and again from Help › Show me around. Its code is `crates/app/src/onboarding.rs`; its words are the approved mockup's. The automated tests cover its logic, its drawing and its clicks headless; the checks below need the real app, a real capture and a real sign-in.

## First-run tour: by hand

On a test account or a clean VM, with the signed MSI of the version under test:

- [ ] Install fresh with "Run Mythicshot when setup finishes" ticked: the main window opens on Home with the welcome card, the rest of the window dimmed. Install again over it (an update): no welcome card.
- [ ] Install fresh with "Start Mythicshot when I sign in" and without "Run Mythicshot when setup finishes", then sign out and in: the app starts in the tray and no window opens; opening it from the tray shows the welcome card.
- [ ] "On this computer only" runs five steps, "This computer and Mythicshot Cloud" seven; each lights the control the mockup lights, with the card beside it and never over it, at the window's default size and with the window resized to its smallest mid-tour (the light follows).
- [ ] The shortcuts on the cards are the ones in Preferences › Hotkeys; change Capture region to another key and restart the tour: the card names the new key. With the installer's Print Screen option off (Snipping Tool keeps the key), step 1 says to click Region and names no key.
- [ ] Step 1 "Try it now": the region selector opens exactly as from the Region tile; Esc brings step 1 back; a capture opens the editor with the cards on the tool column and Save (and on the Cloud path "Send to…"); "Back to the tour" brings the main window to step 2 and leaves the editor open with the picture.
- [ ] Taking the screenshot with Print Screen while step 1 shows follows into the editor in the same way; with the destination picker on, the main window does not come back over the picker.
- [ ] Clicks on the dimmed part do nothing; the lit control works; Tab moves only between the card's buttons and the lit control; Enter or Right is Next, Left is Back, Esc is Skip, and none of them act while a text field has the cursor or a dialog is open (Esc closes the editor's own close question first).
- [ ] Cloud path: Workspace opens the add form with Mythicshot Cloud chosen; pressing Sign in shows the code window and the card does not cover it (at the smallest window size the card waits until the window closes); a sign-in in the browser moves the tour on by itself; "Switch to it" counts as a sign-in; closing the code window goes back to "Choose Mythicshot Cloud".
- [ ] Opening another page from the menu, or a dialog, mid-tour hides the card and shows "The tour is paused." with Resume and End; Resume returns to the step's page.
- [ ] Skip (or Start using Mythicshot, or End the tour), then quit and start again: no welcome card; Help › Show me around starts it again, also while editor cards are showing (those go).
