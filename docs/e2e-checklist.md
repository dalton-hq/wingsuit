# Live checks

Things the hermetic tests can't reach: they need the real desktop, VoiceOver or a real click. Run
them by hand with the app running (`make -C shell run-app`), before a release and after touching the
code named in each item. Each item says what to do and what must happen.

## Bar

- [ ] **VoiceOver reaches Stop and Resume** (`BarView`, `.accessibilityElement(children: .contain)`).
  Turn on VoiceOver. Start a task so the bar shows Acting with its round Stop, then pause an agent so
  it shows Resume. VO-Right through the bar: the text and the button are separate elements, and VO-Space
  on Stop or Resume presses it. SwiftUI builds no accessibility tree without an AX client, so a test
  can't check this.
