# Apple APIs for the Wingsuit shell: verified reference

Recon for the thin Swift menu-bar app (spec sections 3, 5, 7.1, 7.4 and 8). Everything below was compiled and, where noted, run on this Mac on 2026-12-15:

- macOS 26.5 (25F71), Apple Silicon, 16 GB RAM
- Command Line Tools only: SDK `MacOSX26.2.sdk`, `swiftc` 6.2.4
- Builds use plain `swiftc` with the VFS overlay (section 1)

The probe sources are in `docs/reference/apple-probes/`, and `apple-probes/build.sh` builds all of them. "Verified" means it ran and the result was observed. "Compiled" means it compiled only. "Not verified" says why.

## 0. Findings that affect the design

1. **Apple's transcribers miss the 300 ms first-word target.** Timings are from speech onset in real-time-paced 32 ms buffers, with a warm model:
   - `SpeechTranscriber` with `fastResults`: first partial at **600–1270 ms** (mean ~925 ms). Partials then arrive in **bursts about every 0.96 s of audio**.
   - `DictationTranscriber` (progressive): first partial at **615–810 ms** (mean ~730 ms). After that it updates **word by word about every 240 ms**.
   - Both return the final result **~60–240 ms after `finalize`** is called.

   For "intent on every word", `DictationTranscriber` streams much better, and it recognized "Q4" correctly. Its weakness is that punctuation is thin. Consider making it the default partial source, and start the sherpa-onnx fallback sooner (section 3).
2. **Speech Recognition authorization is not needed.** `SpeechAnalyzer`/`SpeechTranscriber` transcribed audio while `SFSpeechRecognizer.authorizationStatus()` was `.notDetermined`. This held inside a signed `Wingsuit.app` with no grants at all, and in CLI tools. Drop that prompt from onboarding. Only the **microphone** prompt is needed for STT.
3. **The shell must drive finalization.** While silence keeps flowing, `SpeechTranscriber` finalized only after ~1.9 s, and `DictationTranscriber` never finalized until the stream ended. The protocol needs a core → shell `stt.finalize` message (or a finalize on PTT up), sent when Smart Turn says the turn ended. The message list in spec section 5 doesn't have one.
4. **TCC uses the "responsible process".** Child processes use the grants of the app that launched them:
   - Verified: the same binary reported all permissions as `true` when run from the terminal host, and all as `false` when spawned by `Wingsuit.app`.
   - So the Rust core, and cua-driver spawned under it, run on **Wingsuit.app's** grants. Wingsuit must hold Accessibility and Screen Recording on their behalf.
   - In development, a core started from a terminal uses the *terminal's* grants instead. Expect different behaviour.
5. **Signing in the login keychain is not prompt-free.**
   - `security import` ran without a prompt.
   - Every `codesign` with that identity put a login-keychain password prompt on screen. With no answer it fails with `errSecInternalComponent`.
   - The fix is a dedicated keychain with a known password. That is now owned by the onboarding agent (section 8).
   - Ad-hoc signing changes the designated requirement (DR) on every build, so TCC grants don't carry over.
6. **Swift 6 mode compiles everything, but it can crash at run time with no warning.** A closure written inside a `@MainActor` type and then called on the audio thread traps (verified, section 9). Recommendation: build the shell with `-swift-version 5`, or use Swift 6 with the nonisolated-callback patterns shown here.

## 1. Toolchain recipe (no Xcode, no SwiftPM)

The stale `/Library/Developer/CommandLineTools/usr/include/swift/module.modulemap` breaks `import Foundation`. Hide it with an overlay:

```sh
: > empty.modulemap
cat > overlay.yaml <<EOF
{ "version": 0, "case-sensitive": "false", "roots": [ { "type": "directory",
  "name": "/Library/Developer/CommandLineTools/usr/include/swift",
  "contents": [ { "type": "file", "name": "module.modulemap", "external-contents": "$PWD/empty.modulemap" } ] } ] }
EOF
swiftc -swift-version 5 -parse-as-library -O \
  -vfsoverlay overlay.yaml -Xcc -ivfsoverlay -Xcc overlay.yaml main.swift -o out
```

- Files with an `@main` type need `-parse-as-library`. Files with top-level statements must not have it.
- `apple-probes/build.sh` applies the overlay only when the stale file exists. It builds every probe plus a bundle, and signs ad-hoc unless `SIGN_ID` is set.
- Compile times are a few seconds per file.
- To catch the trap message when a probe crashes, use `lldb --batch -o run -o bt ./probe`. It works with the CLT.

## 2. Speech framework: exact signatures (SDK 26.2)

Source: `Speech.framework/Modules/Speech.swiftmodule/arm64e-apple-macos.swiftinterface`. All types are `@available(macOS 26.0, *)`.

### SpeechAnalyzer (an `actor`)
```swift
final public actor SpeechAnalyzer : Sendable {
  public convenience init(modules: [any SpeechModule], options: SpeechAnalyzer.Options? = nil)
  public convenience init<S: AsyncSequence & Sendable>(inputSequence: S, modules: [any SpeechModule],
      options: Options? = nil, analysisContext: AnalysisContext = .init(),
      volatileRangeChangedHandler: sending ((CMTimeRange, _ changedStart: Bool, _ changedEnd: Bool) -> Void)? = nil)
      where S.Element == AnalyzerInput
  public convenience init(inputAudioFile: AVAudioFile, modules: [any SpeechModule], options: Options? = nil,
      analysisContext: AnalysisContext = .init(), finishAfterFile: Bool = false,
      volatileRangeChangedHandler: ...) async throws

  func prepareToAnalyze(in audioFormat: AVAudioFormat?) async throws
  func prepareToAnalyze(in: AVAudioFormat?, withProgressReadyHandler: sending ((Progress) -> Void)?) async throws
  var modules: [any SpeechModule] { get }
  func setModules(_ newModules: [any SpeechModule]) async throws

  func start<S>(inputSequence: S) async throws            // returns immediately; analysis runs autonomously
  func start(inputAudioFile: AVAudioFile, finishAfterFile: Bool = false) async throws
  func analyzeSequence<S>(_ inputSequence: S) async throws -> CMTime?   // returns when the input is consumed
  func analyzeSequence(from audioFile: AVAudioFile) async throws -> CMTime?

  func finalize(through: CMTime?) async throws     // nil = everything taken from input so far; returns once finals are published
  func finalizeAndFinishThroughEndOfInput() async throws   // waits for the input sequence to end, finalizes, finishes
  func finalizeAndFinish(through: CMTime) async throws
  func finish(after: CMTime) async throws
  func cancelAnalysis(before: CMTime)              // skip pending work ("catch up")
  func cancelAndFinishNow() async

  var volatileRange: CMTimeRange? { get }
  func setVolatileRangeChangedHandler(_ handler: sending ((CMTimeRange, Bool, Bool) -> Void)?)
  var context: AnalysisContext { get async }
  func setContext(_ newContext: AnalysisContext) async throws

  static func bestAvailableAudioFormat(compatibleWith modules: [any SpeechModule]) async -> AVAudioFormat?
  static func bestAvailableAudioFormat(compatibleWith modules: [any SpeechModule],
                                       considering naturalFormat: AVAudioFormat?) async -> AVAudioFormat?
}
extension SpeechAnalyzer {
  public struct Options : Sendable, Equatable {
    public init(priority: TaskPriority, modelRetention: ModelRetention)
    public enum ModelRetention { case whileInUse, lingering, processLifetime }
  }
}
public struct AnalyzerInput : @unchecked Sendable {
  public init(buffer: AVAudioPCMBuffer)
  public init(buffer: AVAudioPCMBuffer, bufferStartTime: CMTime?)   // nil = right after the previous buffer
  public let buffer: AVAudioPCMBuffer
  public let bufferStartTime: CMTime?
}
public final class AnalysisContext : Sendable {
  public init()
  public var contextualStrings: [ContextualStringsTag: [String]]   // tag .general
  public var userData: [UserDataTag: any Sendable]
}
public enum SpeechModels { public static func endRetention() async }
```

- The analyzer **does not convert audio**. You must feed `bestAvailableAudioFormat`, which on this Mac is **16 kHz, mono, Int16**.
- Finishing the input `AsyncStream` does **not** finish the session. You must call one of the `finish…` methods, or release the analyzer.
- After the session finishes, the result streams end. An error from one module ends every stream.

### SpeechTranscriber
```swift
final public class SpeechTranscriber : SpeechModule, LocaleDependentSpeechModule {
  convenience public init(locale: Locale, preset: Preset)
  convenience public init(locale: Locale, transcriptionOptions: Set<TranscriptionOption>,
                          reportingOptions: Set<ReportingOption>, attributeOptions: Set<ResultAttributeOption>)
  public enum TranscriptionOption { case etiquetteReplacements }
  public enum ReportingOption { case volatileResults, alternativeTranscriptions, fastResults }
  public enum ResultAttributeOption { case audioTimeRange, transcriptionConfidence }
  public static var isAvailable: Bool { get }                       // true here
  public static var supportedLocales: [Locale] { get async }        // 30 here
  public static func supportedLocale(equivalentTo: Locale) async -> Locale?
  public static var installedLocales: [Locale] { get async }
  public var selectedLocales: [Locale] { get }
  public var availableCompatibleAudioFormats: [AVAudioFormat] { get async }   // [] until assets are installed
  public var results: some Sendable & AsyncSequence<Result, any Error> { get }
  public struct Result : SpeechModuleResult, Sendable, Equatable, Hashable {
    public let range: CMTimeRange
    public let resultsFinalizationTime: CMTime
    public var text: AttributedString { get }       // runs carry .audioTimeRange / .transcriptionConfidence
    public let alternatives: [AttributedString]
  }
}
extension SpeechModuleResult { public var isFinal: Bool { get } }  // == resultsFinalizationTime >= range.end
```

Presets, from the swiftdoc:

| Preset | volatileResults | fastResults | alternativeTranscriptions | audioTimeRange |
|---|---|---|---|---|
| `transcription` | – | – | – | – |
| `transcriptionWithAlternatives` | – | – | ✓ | – |
| `timeIndexedTranscriptionWithAlternatives` | – | – | ✓ | ✓ |
| `progressiveTranscription` | ✓ | ✓ | – | – |
| `timeIndexedProgressiveTranscription` | ✓ | ✓ | – | ✓ |

- The doc for `fastResults` says it "reduces per-result latency by examining less previous context, using a smaller window".
- A volatile result with empty text revokes the earlier volatile results for its range.

### DictationTranscriber
```swift
final public class DictationTranscriber : SpeechModule, LocaleDependentSpeechModule {
  convenience public init(locale: Locale, preset: Preset)
  convenience public init(locale: Locale, contentHints: Set<ContentHint>, transcriptionOptions: Set<TranscriptionOption>,
                          reportingOptions: Set<ReportingOption>, attributeOptions: Set<ResultAttributeOption>)
  public struct ContentHint { static let shortForm, farField, atypicalSpeech
                              static func customizedLanguage(modelConfiguration: SFSpeechLanguageModel.Configuration) -> ContentHint }
  public enum TranscriptionOption { case punctuation, emoji, etiquetteReplacements }
  public enum ReportingOption { case volatileResults, alternativeTranscriptions, frequentFinalization }
  public enum ResultAttributeOption { case audioTimeRange, transcriptionConfidence }
  // supportedLocales (54 here), supportedLocale(equivalentTo:), installedLocales, results, Result: same shape as SpeechTranscriber
}
```

| Preset | shortForm | volatileResults | frequentFinalization | audioTimeRange | punctuation |
|---|---|---|---|---|---|
| `phrase` | ✓ | – | – | – | – |
| `shortDictation` | ✓ | – | – | – | ✓ |
| `progressiveShortDictation` | ✓ | ✓ | ✓ | – | ✓ |
| `longDictation` | – | – | – | – | ✓ |
| `progressiveLongDictation` | – | ✓ | – | – | ✓ |
| `timeIndexedLongDictation` | – | – | – | ✓ | ✓ |

`SpeechDetector` (a VAD module) also exists: `init(detectionOptions: .init(sensitivityLevel: .low/.medium/.high), reportResults: Bool)`. Its assets were already installed here. Its results "currently only support error handling". It was not tested further, because the core uses Silero.

### AssetInventory
```swift
final public class AssetInventory {
  public static var maximumReservedLocales: Int { get }              // 5 here
  public static var reservedLocales: [Locale] { get async }
  @discardableResult public static func reserve(locale: Locale) async throws -> Bool
  @discardableResult public static func release(reservedLocale: Locale) async -> Bool
  public enum Status : Comparable { case unsupported, supported, downloading, installed }
  public static func status(forModules: [any SpeechModule]) async -> Status
  public static func assetInstallationRequest(supporting: [any SpeechModule]) async throws -> AssetInstallationRequest?
}
final public class AssetInstallationRequest : NSObject, ProgressReporting, Sendable {
  public var progress: Progress { get }
  public func downloadAndInstall() async throws
}
```

Observed on this Mac:
- **Reservations are per client.** A bundled app is keyed by its bundle id. An unbundled binary is keyed by its executable name: the log says "Application does not have a bundle identifier; using unstable "<name>" as client identifier".
- Each new client therefore starts at `.supported`, with `bestAvailableAudioFormat == nil` and empty `availableCompatibleAudioFormats`. After `downloadAndInstall()` it is `.installed`. That took **2.2–3.3 s** here because the model was already on disk. It auto-reserves `en_US`.
- `assetInstallationRequest` can return a request even when the status is already `.installed`. Calling it is cheap.

Locales:
- `supportedLocale(equivalentTo:)` maps `en_IL` → `en_US` and `en` → `en_US`. The user's `Locale.current` is `en_IL`.
- It also maps `he-IL` → `he_IL`, yet the status for `he_IL` is `.unsupported`. Always check `AssetInventory.status`.

New `SFSpeechError.Code` values: `audioDisordered`, `unexpectedAudioFormat`, `noModel`, `assetLocaleNotAllocated`, `tooManyAssetLocalesAllocated`, `incompatibleAudioFormats`, `moduleOutputFailed`, `cannotAllocateUnsupportedLocale`, `insufficientResources`.

### Verified streaming setup (from `stt_stream.swift`)
```swift
let locale = await SpeechTranscriber.supportedLocale(equivalentTo: Locale.current) ?? Locale(identifier: "en-US")
let transcriber = SpeechTranscriber(locale: locale, preset: .progressiveTranscription)   // or DictationTranscriber, below
if let req = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
    try await req.downloadAndInstall()
}
guard let fmt = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber]) else { /* assets missing */ }
let analyzer = SpeechAnalyzer(modules: [transcriber],
                              options: .init(priority: .userInitiated, modelRetention: .processLifetime))
try await analyzer.prepareToAnalyze(in: fmt)                 // at launch: cold 0.5–2.4 s, warm 2–160 ms
let (stream, cont) = AsyncStream.makeStream(of: AnalyzerInput.self)
let reader = Task {
    for try await r in transcriber.results {
        let text = String(r.text.characters)
        for run in r.text.runs { if let tr = run.audioTimeRange { /* word timing: tr.start.seconds … */ } }
        send(r.isFinal ? "transcript.final" : "transcript.partial", text, r.range)
    }
}
try await analyzer.start(inputSequence: stream)
// per 32 ms mic frame, already converted to `fmt` (16 kHz Int16 mono):
cont.yield(AnalyzerInput(buffer: pcm16k))
// on end of turn from the core:
try await analyzer.finalize(through: nil)        // final arrives ~60–240 ms later
// on shutdown:
cont.finish(); try await analyzer.finalizeAndFinishThroughEndOfInput()
```

`DictationTranscriber` configuration used for the measurements:
```swift
DictationTranscriber(locale: locale, contentHints: [.shortForm], transcriptionOptions: [.punctuation],
                     reportingOptions: [.volatileResults, .frequentFinalization], attributeOptions: [.audioTimeRange])
```

## 3. Measured latencies (`stt_stream.swift`)

**Method.**
- Input: `say -v Samantha` → `afconvert -f WAVE -d LEI16@16000 -c 1`.
- Two clips: "open the Q4 sheet and update the totals" (2.45 s) and a 6.2 s sentence.
- The clip is padded with leading silence (`--lead`), then streamed in **32 ms buffers paced in real time**. Buffer k is delivered at start + (k+1)·32 ms, like a mic buffer that just filled.
- Speech onset and offset come from energy (−45 dBFS over 10 ms).
- Timestamps use `CLOCK_UPTIME_RAW`.
- "Finalize → final" calls `finalize(through: nil)` 300 ms after speech end, as a stand-in for Smart Turn's end-of-turn.
- Model warm, one analyzer per utterance in one process, load average 6–8. Under load average 15–20, outliers reached 1.2–6.7 s.

| | `SpeechTranscriber` `.progressiveTranscription` (volatile + fast) | `DictationTranscriber` (volatile + frequentFinalization) |
|---|---|---|
| Speech onset → first partial word | 602–1268 ms (by window alignment: lead 0.2 s ≈ 910, 0.5 s ≈ 605, 0.8 s ≈ 1266) | 616–811 ms (lead 0.2 s ≈ 625, 0.5 s ≈ 805, 0.8 s ≈ 760) |
| Partial cadence | bursts every ~0.96 s of audio (at 1.09, 2.05, 3.01, 3.97, 4.93, 5.89 s); each burst lands 20–75 ms after its window closes | word by word, ~240 ms apart; text trails the audio by 120–400 ms |
| `finalize` call → final result | 62–240 ms (9 runs, median ~91) | 56–134 ms (9 runs, median ~80) |
| End of fed audio → final (`finalizeAndFinishThroughEndOfInput`) | 51–860 ms, usually < 200 ms | 29–125 ms |
| Finalizes on its own during 3 s of trailing silence? | yes, but only ~1.9 s after speech end | no (only at end of stream) |
| "Q4" in the short clip | partials "qu 4"; final "queue 4" (short clip), "Q4" (long clip) | "Q4" from the 4th partial on |
| Punctuation/casing | good ("Open the Q4 sheet and update the totals.") | final had no trailing period; one run dropped the last "s" when the stream ended with no trailing silence |
| Word time ranges | first word's range starts at 0.00 (absorbs the leading silence) | true onset (0.48 s with 0.5 s lead) |

Other observations:
- **Without `fastResults`** (`reportingOptions: [.volatileResults]` only), no partial arrives until ~2.5 s in, then all at once. `fastResults` is what makes `SpeechTranscriber` stream, and it costs accuracy.
- **Two modules in one analyzer** (a fast `SpeechTranscriber` plus a `.transcription` one for accurate finals) share an engine. The fast one lost its cadence: its first partial came at 3.5 s.
- **`contextualStrings` = ["Q4", "Q4 sheet", "totals"]** made no difference for `SpeechTranscriber`.
- **File-based analysis** (`analyzeSequence(from:)` inside the bundle) produced "Open the Q4 sheet, then update the totals." Note "then" for "and".
- Recognition runs out of process in `/System/Library/Frameworks/Speech.framework/.../localspeechrecognition.xpc`. RSS was ~30 MB for the service and ~20 MB for the client probe. It doesn't compete with Kev for RAM in our process.

**Against the 300 ms target:**
- Both transcribers miss it. The first word can't appear until it is fully spoken: "Open" ends ~0.3 s after onset.
- `DictationTranscriber` shows each word ~0.3–0.5 s after the word ends. `SpeechTranscriber` takes 0.3–1 s.
- The M1 report should say this. The sherpa-onnx streaming fallback in spec 7.1 is the way to reach < 300 ms.

## 4. Authorization (speech and microphone)

| Check | Result |
|---|---|
| Unbundled CLI, `SFSpeechRecognizer.authorizationStatus() == .notDetermined` | `SpeechTranscriber` and `DictationTranscriber` streamed and finalized normally. tccd logged only `preflight=yes` checks for `kTCCServiceSpeechRecognition`. |
| `Wingsuit.app` (`dev.wingsuit.app`), no grants at all | Transcription works; speech auth stays `0`. |
| `SFSpeechRecognizer.requestAuthorization` from a CLI | tccd showed the prompt **attributed to the responsible app**: `com.t3tools.t3code`, the terminal host. It was approved, so **T3 Code now has Speech Recognition permission** (remove it in System Settings › Privacy & Security › Speech Recognition if you don't want it). Status became `3` for every CLI tool run from it. |
| Microphone | Not exercised. `AVCaptureDevice.authorizationStatus(for: .audio)` is `.notDetermined` for both T3 Code and Wingsuit. Starting the engine would prompt. The tap code is compiled, and the conversion path is verified offline (section 5.7). |

**What the app bundle needs for STT:**
- `NSMicrophoneUsageDescription`. Without it, the process is killed on first mic access.
- `com.apple.security.device.audio-input` if it is signed with the hardened runtime (`--options runtime`).
- `NSSpeechRecognitionUsageDescription` is only required if code calls `SFSpeechRecognizer.requestAuthorization` or uses the legacy `SFSpeechRecognizer`. It is harmless to include.
- No other entitlements, and no App Sandbox: the sandbox would block event taps and other apps' AX.

## 5. Shell APIs: verified snippets

### 5.1 Non-activating panel that can take typing (`shell_ui.swift`, `panel_activation.swift`): verified
```swift
final class KeyablePanel: NSPanel {
    override var canBecomeKey: Bool { true }     // borderless/nonactivating panels refuse key by default
    override var canBecomeMain: Bool { false }
}
let p = KeyablePanel(contentRect: NSRect(x: 0, y: 0, width: 360, height: 120),
                     styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView, .utilityWindow],
                     backing: .buffered, defer: false)
p.isFloatingPanel = true
p.level = .statusBar                                        // 25: above normal and floating windows
p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
p.hidesOnDeactivate = false
p.titleVisibility = .hidden; p.titlebarAppearsTransparent = true
p.isMovableByWindowBackground = true
let host = NSHostingView(rootView: PanelView())            // SwiftUI; TextField with @FocusState
p.contentView = host
p.setContentSize(host.fittingSize)
p.makeKeyAndOrderFront(nil)                                 // never call NSApp.activate
```

Result (Dia was frontmost):
- `panel.isKeyWindow == true`, and the first responder is `_SystemTextFieldFieldEditor`, so typing goes to the field.
- `NSWorkspace.frontmostApplication` and `menuBarOwningApplication` stay **Dia**, and `Dia.isActive` stays `true`.
- Gotcha: **`NSApp.isActive` reads `true`** once the panel is key, even though nothing visibly activated. Judge focus stealing by `frontmostApplication`, not by `isActive`.
- `orderFrontRegardless()` also made the panel key, because the SwiftUI field requested focus. So the **bar** should be a panel with `canBecomeKey == false`, so a click on it never takes the keyboard.
- Not verified by hand: whether key focus returns to the user's window after `orderOut`.

### 5.2 Click-through overlay per screen: verified
```swift
for screen in NSScreen.screens {
    let w = NSWindow(contentRect: screen.frame, styleMask: [.borderless], backing: .buffered, defer: false)
    w.setFrame(screen.frame, display: false)
    w.isOpaque = false; w.backgroundColor = .clear; w.hasShadow = false
    w.ignoresMouseEvents = true
    w.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.overlayWindow)))   // 102
    w.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
    w.contentView = NSHostingView(rootView: OverlayView())
    w.orderFrontRegardless()
}
```

- Two screens were found: built-in at (0, 0, 1800×1169) and a DELL at (1800, −147, 2560×1440).
- Click-through was verified two ways:
  - A synthetic mouse-moved over the overlay reported `mouseEventWindowUnderMousePointer` = Dia's window, not the overlay.
  - `NSWindow.windowNumber(at:belowWindowWithWindowNumber: 0)` also skipped the overlay.
- `ignoresMouseEvents` applies to the whole window. Badges, the confirm toast and the Stuck card need **their own small panels** that take clicks.
- Behaviour across Space and full-screen switches was not exercised.

### 5.3 Menu-bar item, no Dock icon: verified
```swift
NSApplication.shared.setActivationPolicy(.accessory)        // what LSUIElement=true gives a bundle
let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
item.button?.image = NSImage(systemSymbolName: "chevron.up", accessibilityDescription: "Wingsuit")
item.button?.title = " 2"                                    // active agent count
item.menu = menu                                             // or item.button?.action for a click
```

In the bundle, `LSUIElement = true` gave `NSApp.activationPolicy() == .accessory` (1) with no code.

### 5.4 Listen-only event tap: mouse-down and key-down with target pid and window: verified (with the terminal host's grants)
```swift
var mask: CGEventMask = 0
for t: CGEventType in [.leftMouseDown, .rightMouseDown, .otherMouseDown, .keyDown] { mask |= 1 << CGEventMask(t.rawValue) }
let cb: CGEventTapCallBack = { _, type, event, _ in
    if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
        if let tap = eventTap { CGEvent.tapEnable(tap: tap, enable: true) }; return Unmanaged.passUnretained(event)
    }
    let pid   = event.getIntegerValueField(.eventTargetUnixProcessID)
    let win   = event.getIntegerValueField(.mouseEventWindowUnderMousePointer)                    // mouse events only
    let winOK = event.getIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent)
    let key   = event.getIntegerValueField(.keyboardEventKeycode)
    let rep   = event.getIntegerValueField(.keyboardEventAutorepeat) != 0
    // event.timestamp is ns on the mach clock (same base as CLOCK_UPTIME_RAW)
    return Unmanaged.passUnretained(event)
}
eventTap = CGEvent.tapCreate(tap: .cgAnnotatedSessionEventTap, place: .headInsertEventTap, options: .listenOnly,
                             eventsOfInterest: mask, callback: cb, userInfo: nil)
CFRunLoopAddSource(CFRunLoopGetMain(), CFMachPortCreateRunLoopSource(nil, eventTap, 0), .commonModes)
CGEvent.tapEnable(tap: eventTap!, enable: true)
```

- **Use `.cgAnnotatedSessionEventTap`.** On `.cgSessionEventTap` the window-under-pointer fields were always 0. On the annotated tap they held the real window number (80650 for Dia). `eventTargetUnixProcessID` is set on both.
- **Key-down events carry the target pid, not a window id.** Get the window from the pid's AX focused window, or from the first layer-0 entry of `CGWindowListCopyWindowInfo` for that pid.
- **Permission:**
  - Apple gates this with Input Monitoring (`CGPreflightListenEventAccess` / `CGRequestListenEventAccess`).
  - In `Wingsuit.app` with no grants, a mouse-only listen tap was **created (non-nil) but received 0 events** while synthetic moves were posted. A non-nil tap does not mean events will flow.
  - Keyboard taps were not tried in the bundle, because that raises the Input Monitoring prompt.
  - Plan to request Input Monitoring. Whether Accessibility alone would cover it is not verified.

### 5.5 Global ⌥Space hold/tap: Carbon hotkey, registration verified
```swift
import Carbon.HIToolbox
var spec = [EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
            EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased))]
let handler: EventHandlerUPP = { _, event, _ in
    let now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
    if GetEventKind(event) == UInt32(kEventHotKeyPressed) { downAt = now /* PTT down */ }
    else { let held = now - downAt; /* < 300 ms: tap = toggle hands-free; else PTT up */ }
    return noErr
}
InstallEventHandler(GetApplicationEventTarget(), handler, 2, &spec, nil, nil)
var ref: EventHotKeyRef?
RegisterEventHotKey(UInt32(kVK_Space), UInt32(optionKey), EventHotKeyID(signature: OSType(0x5753_5554), id: 1),
                    GetApplicationEventTarget(), 0, &ref)    // 0 = OK; -9878 (eventHotKeyExistsErr) = taken
```

- `RegisterEventHotKey(⌥Space)` returned **0**: ⌥Space is free on this Mac.
- The hotkey consumes the key, so the user's app never sees it. It needs no permission.
- Press and release delivery was verified with a plain F19 hotkey: pressed ~60 ms after the post, released when the key went up. This worked with both `GetApplicationEventTarget()` and `GetEventDispatcherTarget()`.
- **Synthetic events with modifiers did not trigger modifier hotkeys.** Three variants were tried (flags on the key event; real modifier key-down events first; posted at the session tap). Hotkey matching ignores the flags on posted CGEvents. So **⌥Space can only be checked by hand**: hold it and tap it once in M1.
- Not tested: whether holding the key auto-repeats `Pressed` events. Make the hold/tap logic ignore a `Pressed` that arrives while the key is already down.

### 5.6 Double Esc: verified logic (tested on F19)
Use the listen-only tap (5.4). It doesn't consume Esc, so the user's app still sees both presses.
```swift
struct DoubleTapDetector {           // two key-downs within `window` ns; auto-repeat ignored; any other key resets
    let keycode: Int64; let window: UInt64; var last: UInt64 = 0
    mutating func feed(keycode k: Int64, isRepeat: Bool, at t: UInt64) -> Bool {
        guard k == keycode, !isRepeat else { if k != keycode { last = 0 }; return false }
        defer { last = t }
        if last != 0 && t - last <= window { last = 0; return true }
        return false
    }
}
var esc = DoubleTapDetector(keycode: Int64(kVK_Escape), window: 400_000_000)
```

- Two F19 presses 150 ms apart were detected.
- **Never post a synthetic Esc in tests.** It goes to the frontmost app, which may be the terminal running an agent session, and Esc interrupts it.
- A real Esc Esc needs Input Monitoring (5.4).

### 5.7 AVAudioEngine input → 16 kHz mono Int16 with capture time: compiled; conversion verified offline
```swift
let pcm16k = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16000, channels: 1, interleaved: true)!
final class PCMConverter {                      // block API so sample-rate conversion works
    let converter: AVAudioConverter; let outFormat: AVAudioFormat
    init?(from: AVAudioFormat, to: AVAudioFormat) {
        guard let c = AVAudioConverter(from: from, to: to) else { return nil }
        c.primeMethod = .none; converter = c; outFormat = to
    }
    func convert(_ input: AVAudioPCMBuffer) throws -> AVAudioPCMBuffer {
        let cap = AVAudioFrameCount((Double(input.frameLength) * outFormat.sampleRate / input.format.sampleRate).rounded(.up)) + 16
        let out = AVAudioPCMBuffer(pcmFormat: outFormat, frameCapacity: cap)!
        nonisolated(unsafe) let input = input          // the input block is @Sendable in SDK 26
        let fed = Box(false); var err: NSError?
        let st = converter.convert(to: out, error: &err) { _, s in
            if fed.v { s.pointee = .noDataNow; return nil }
            fed.v = true; s.pointee = .haveData; return input
        }
        if st == .error { throw err! }
        return out
    }
}
// Tap (in a NON-isolated class: see section 9):
input.installTap(onBus: 0, bufferSize: 1024, format: inFmt) { buf, when in
    let captureNs = when.isHostTimeValid ? hostTimeToNs(when.hostTime) : clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
    let out = try! conv.convert(buf)       // then slice into 512-sample frames, +32_000_000 ns per frame
}
engine.prepare(); try engine.start()
```

- A 48 kHz Float32 tone (5.000 s) became 79,796 Int16 frames at 16 kHz, against 80,000 expected. With `.noDataNow` the converter holds back ~13 ms of filter tail until it is flushed. That's fine for streaming. Stamp frames from the tap's `hostTime`, not from an output sample count.
- Live capture was not run, because it would raise the mic prompt (section 4).

**Echo cancellation: compiled, not run live.** `input.setVoiceProcessingEnabled(true)` takes the sound the output device plays out of the mic (`AVAudioIONode.h`).
- Call it while the engine is stopped, and read the format afterwards. It turns a mono mic into several channels. The header does not say which one is cleaned. Other projects report channel 0, so Wingsuit copies that one before conversion.
- It works on real devices only, never in manual rendering, so no offline test can cover the cancellation itself.
- It lowers other apps' sound. `voiceProcessingOtherAudioDuckingConfiguration` sets how much; there is no "off".
- It fails for some pairs of input and output devices, and makes a private `VPAUAggregateAudioDevice` that can show up among the inputs.

### 5.8 Vision text recognition with boxes: verified (`services.swift`)
```swift
// Swift API (macOS 15+)
var req = RecognizeTextRequest()
req.recognitionLevel = .accurate                     // or .fast
req.recognitionLanguages = [Locale.Language(identifier: "en-US")]
req.usesLanguageCorrection = true; req.customWords = ["Q4"]   // also: minimumTextHeightFraction, regionOfInterest
let obs: [RecognizedTextObservation] = try await req.perform(on: url)   // also CGImage, CVPixelBuffer, Data, CIImage
for o in obs {
    let text = o.topCandidates(1).first?.string ?? ""
    let px = o.boundingBox.toImageCoordinates(imageSize, origin: .upperLeft)   // CGRect in pixels, top-left origin
}
// Legacy API (macOS 10.15+)
let r = VNRecognizeTextRequest(); r.recognitionLevel = .accurate
try VNImageRequestHandler(url: url).perform([r])
for o in r.results ?? [] { let rect = VNImageRectForNormalizedRect(o.boundingBox, w, h) }  // bottom-left origin
```

Results on a 900×260 PNG with three lines:
- `VNRecognizeTextRequest` `.fast`: 99–148 ms, confidence 0.5.
- `VNRecognizeTextRequest` `.accurate`: 320–346 ms, confidence 1.0.
- `RecognizeTextRequest` `.accurate`: 124–132 ms, with the same boxes.
- macOS 26 adds `RecognizedTextObservation.transcript`, `.isTitle`, `.boundingRegion` and `.textDirection`.

### 5.9 AVSpeechSynthesizer: verified silently
```swift
let synth = AVSpeechSynthesizer()                   // keep one alive; pre-warm at launch
let u = AVSpeechUtterance(string: "Sending in three seconds.")
u.voice = AVSpeechSynthesisVoice(language: "en-US") // Samantha here; 41 English voices installed
synth.speak(u)                                      // aloud; stopSpeaking(at: .immediate) for barge-in
synth.write(u) { buf in /* AVAudioPCMBuffer chunks; frameLength == 0 marks the end (can come more than once) */ }
```

- `write` produced 22.05 kHz mono Float32.
- The first buffer arrived after **515–709 ms cold** and **~250 ms warm**. The whole 1.45 s phrase was rendered in ~270 ms.
- `speak()` was not played aloud.

### 5.10 Unix domain socket client: verified
```swift
// Network.framework
let conn = NWConnection(to: .unix(path: path), using: .tcp)      // stream socket over AF_UNIX
conn.stateUpdateHandler = { if case .ready = $0 { … } }
conn.start(queue: q)
conn.send(content: frame, completion: .contentProcessed { err in … })
conn.receive(minimumIncompleteLength: n, maximumLength: n) { data, _, isComplete, err in … }
// Frame used: u32 BE length (of kind + payload), u8 kind (1 = JSON, 2 = audio), payload.
//   audio payload = u64 BE capture ns + PCM16LE samples (512 samples = 1024 B).
```

- Round trip through a POSIX echo server:
  - POSIX client, 1037 B audio frame: p50 6 µs, p95 18 µs.
  - `NWConnection` client, 52 B JSON frame: p50 20 µs, p95 32 µs.
- Both clients work. POSIX is simpler for a blocking audio writer.
- **`sun_path` is 104 bytes.** Longer paths are silently truncated by `bind`/`connect` (the socket appeared at a cut-off path), and `NWEndpoint.unix(path:)` **traps**. `~/Library/Application Support/Wingsuit/core.sock` is ~62 bytes here. Check the length and fail clearly.
- The spec says "length, kind, payload" but doesn't say whether the length includes the kind byte. The probe counts it. Pin this in `proto/`.

### 5.11 One clock: verified
```swift
let ns = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
var tb = mach_timebase_info_data_t(); mach_timebase_info(&tb)     // 125/3 on this Mac (24 MHz ticks)
func hostTimeToNs(_ t: UInt64) -> UInt64 { t * UInt64(tb.numer) / UInt64(tb.denom) }
```

- `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` equals `mach_absolute_time() * 125 / 3` exactly (0 ns difference).
- `AVAudioTime.hostTime` is in mach ticks: `hostTime(forSeconds: 1)` = 24,000,000.
- `CGEvent.timestamp` is in ns on the same base.
- `CLOCK_MONOTONIC_RAW` is ahead of it by the time spent asleep (37 days here), so don't mix the two.
- **Rust side:** the `libc` crate (0.2.191 in `~/.cargo`) has `CLOCK_UPTIME_RAW` (8), `clock_gettime` and `mach_absolute_time`, but **no `clock_gettime_nsec_np`**. Either:
  - call `libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut ts)` and compute `tv_sec*1e9 + tv_nsec`, or
  - declare `extern "C" { fn clock_gettime_nsec_np(id: libc::clockid_t) -> u64; }`.

## 6. Permissions by feature

| Feature | TCC service | Info.plist key | Verified behaviour |
|---|---|---|---|
| Mic capture (AVAudioEngine) | Microphone | `NSMicrophoneUsageDescription` (required); hardened runtime also needs `com.apple.security.device.audio-input` | not run (it would prompt) |
| SpeechTranscriber / DictationTranscriber | none in practice | `NSSpeechRecognitionUsageDescription` only for `requestAuthorization` / legacy API | works with speech auth `.notDetermined` (CLI and bundle) |
| Speech model assets | none; per-app reservation, max 5 locales | – | first use per bundle id: 2–3 s install |
| ⌥Space hotkey (Carbon) | none | – | registered OK |
| Esc Esc, typing takeover (listen-only keyDown tap) | Input Monitoring | – | works with the terminal's grant |
| Mouse-down takeover (listen-only mouse tap) | gated in practice | – | tap created but no events without grants |
| Posting events, AX on other apps (cua-driver as a descendant) | Accessibility | – | attributed to Wingsuit.app |
| Window capture for Vision / cua-driver | Screen Recording | – | attributed to Wingsuit.app |
| Vision OCR on an image, AVSpeechSynthesizer, NSPanel/overlay/status item, Unix socket | none (not sandboxed) | – | verified |

- **Prompt calls:** `AVCaptureDevice.requestAccess(for: .audio)`, `CGRequestListenEventAccess()`, `AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt: true])` and `CGRequestScreenCaptureAccess()`.
- **Silent checks:** `AVCaptureDevice.authorizationStatus`, `CGPreflightListenEventAccess`, `AXIsProcessTrusted`, `CGPreflightPostEventAccess` and `CGPreflightScreenCaptureAccess`.

## 7. App bundle with only swiftc

Layout (`apple-probes/build.sh` builds it):
```
Wingsuit.app/Contents/
  Info.plist
  MacOS/Wingsuit          # swiftc output
  MacOS/wingsuit-core     # Rust core (child process; inherits Wingsuit's TCC identity)
  Resources/              # assets
```

`apple-probes/bundle/Info.plist`, as verified with `plutil -lint`:
```xml
<key>CFBundleIdentifier</key><string>dev.wingsuit.app</string>
<key>CFBundleName</key><string>Wingsuit</string>
<key>CFBundleDisplayName</key><string>Wingsuit</string>
<key>CFBundleExecutable</key><string>Wingsuit</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>LSMinimumSystemVersion</key><string>26.0</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
<key>NSMicrophoneUsageDescription</key><string>Wingsuit listens while you hold ⌥Space so you can drive your Mac by voice.</string>
<key>NSSpeechRecognitionUsageDescription</key><string>Wingsuit turns your speech into text on this Mac.</string>
```

`apple-probes/bundle/entitlements.plist` holds only `com.apple.security.device.audio-input = true`. It is needed with `--options runtime`.

Sign inside-out, without `--deep`:
```sh
codesign --force --sign "$ID" --identifier dev.wingsuit.core --options runtime --timestamp=none Wingsuit.app/Contents/MacOS/wingsuit-core
codesign --force --sign "$ID" --identifier dev.wingsuit.app  --options runtime --timestamp=none \
         --entitlements entitlements.plist Wingsuit.app
codesign --verify --deep --strict Wingsuit.app
codesign -d -r- Wingsuit.app          # shows the designated requirement TCC will store
```

Launch it through LaunchServices so the app is its own responsible process, and capture its output:
```sh
open -W -n --stdout "$PWD/out.txt" --stderr "$PWD/err.txt" Wingsuit.app
```

In the signed bundle:
- activation policy `.accessory`
- every TCC preflight `false`
- assets installed for `dev.wingsuit.app`
- transcription worked
- the child `wingsuit-core` reported every permission `false`, even though the same binary reports `true` when run from the terminal (finding 4)

## 8. Signing so TCC grants survive rebuilds

| Signature | Designated requirement | TCC across rebuilds |
|---|---|---|
| Ad-hoc (`--sign -`; the linker also ad-hoc signs by default) | `cdhash H"…"`, **changes every build** | grants lost; Accessibility and Input Monitoring entries typically go stale and must be removed and re-added |
| Self-signed identity | `identifier "dev.wingsuit.app" and certificate leaf = H"88d5affa…"`, **identical after a rebuild and re-sign** (verified) | expected to survive, because TCC matches the stored requirement. Not yet confirmed with a real grant: grant the mic once, rebuild, and confirm there's no new prompt |

`spctl` rejects the self-signed app ("origin=Wingsuit Local Dev"). That doesn't matter for apps built and run locally. `find-identity` lists the identity as `CSSMERR_TP_NOT_TRUSTED`, and `codesign` uses it anyway. No trust settings are needed, and adding them would need a password prompt.

**What was tried, and what happened:**
```sh
# 1. Certificate with LibreSSL (/usr/bin/openssl 3.3.6), no prompt
cat > cert.cnf <<'EOF'
[ req ]
distinguished_name = dn
x509_extensions = ext
prompt = no
[ dn ]
CN = Wingsuit Local Dev
[ ext ]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
/usr/bin/openssl req -x509 -newkey rsa:2048 -sha256 -days 3650 -nodes -config cert.cnf -keyout key.pem -out cert.pem
/usr/bin/openssl pkcs12 -export -inkey key.pem -in cert.pem -name "Wingsuit Local Dev" -out wingsuit-dev.p12 -passout pass:wingsuit
#    (Homebrew OpenSSL 3 would need -legacy for `security` to read the .p12.)
# 2. Import into the login keychain: "1 identity imported", no prompt
security import wingsuit-dev.p12 -k ~/Library/Keychains/login.keychain-db -P wingsuit -T /usr/bin/codesign
# 3. Sign: each run showed a login-keychain password prompt on the user's screen
codesign --force --sign "Wingsuit Local Dev" --identifier dev.wingsuit.app ... Wingsuit.app
#    -> exit 0 when the prompt was answered; errSecInternalComponent when it wasn't
```

**Outcome:**
- The login keychain is **not** prompt-free for `codesign`.
- Making it prompt-free needs `security set-key-partition-list -S apple-tool:,apple: -s -k <login password>`, which requires the user's login password.

**Fallback:**
- Use a dedicated keychain created with a known password: `security create-keychain -p`, then `set-key-partition-list` with that password, unlock it at build time, and sign with `codesign --keychain <path>`.
- The onboarding agent now owns this. It was not tested here: the coordinator stopped all keychain work.
- Until then, build ad-hoc and expect TCC re-prompts after each rebuild.

**Items this recon created (to be cleaned up by the owner, not deleted here):**
- In `~/Library/Keychains/login.keychain-db`: a certificate plus private key named **"Wingsuit Local Dev"**, SHA-1 `88D5AFFA34718B66D6FC8383B621078FE325B40D`, imported with the `security import` command above. The ACL trusts `/usr/bin/codesign`.
- Key material in the session scratchpad `apple/sign/`: `key.pem`, `cert.pem`, `wingsuit-dev.p12` (password `wingsuit`), `cert.cnf`.
- TCC: Speech Recognition was granted to **T3 Code** (`com.t3tools.t3code`) by the `requestAuthorization` test.
- Speech asset reservations (`en_US`) for the client ids `dev.wingsuit.app` and several probe executable names. These are harmless; the system releases unused ones.

## 9. Swift 6 language mode vs `-swift-version 5`

Every probe compiles with **0 errors and 0 warnings in both modes** after these Swift 6 changes:

| Swift 6 friction | Fix used |
|---|---|
| `DispatchQueue.main.asyncAfter` closures are `@Sendable`, so capturing `self` or a `CGEventSource` is an **error** | `@MainActor func after(_ s: Double, _ body: @escaping @MainActor () -> Void) { Task { @MainActor in try? await Task.sleep(for: .seconds(s)); body() } }` |
| An `NSApplicationDelegate` class with extra methods isn't main-actor isolated, so calls into `@MainActor` helpers fail | mark the delegate `@MainActor` |
| `AVAudioConverterInputBlock` is `@Sendable`, so capturing the input `AVAudioPCMBuffer` gives a warning | `nonisolated(unsafe) let input = input` |
| C callbacks (`CGEventTapCallBack`, `EventHandlerUPP`) can't capture state | `nonisolated(unsafe)` globals, or the `userInfo` refcon |
| Shared mutable state across tasks | a small `@unchecked Sendable` lock box |

**The real hazard is silent.** In Swift 6 mode, a closure formed inside a `@MainActor` type is main-actor isolated. When AVAudioEngine calls that tap block on the render thread, the runtime isolation check **traps (SIGTRAP, exit 133)**. The compiler gives no error or warning (`tap_isolation.swift --isolated`). The same code in `-swift-version 5` runs.

- Fix: create every system callback (audio tap, event tap, `SpeechAnalyzer` handlers, Network and dispatch handlers) in a `nonisolated` function or a non-isolated class.
- The `stt_stream`, `services` and `shell_ui` probes follow this rule and run in Swift 6 mode.

**Recommendation:**
- Build the shell with **`-swift-version 5`**, on the same 6.2 compiler. It removes the runtime-trap class of bugs and the boilerplate. The shell is thin and its UI state is a pure reducer anyway.
- If Swift 6 mode is wanted later, keep the patterns above, and add a test that runs the audio tap off-main.

## 10. Gotchas (all observed here)

1. **Wrong audio format crashes, it doesn't throw.** Feeding a Float32 buffer to a module that wants Int16 crashed in `SpeechRecognizerWorker.preRunRecognition` with "Failed precondition: Audio sample data must be 16-bit signed integers". Always convert to `bestAvailableAudioFormat`.
2. `bestAvailableAudioFormat` is `nil` and `availableCompatibleAudioFormats` is empty until assets are installed for **this client id**. Unbundled binaries each get their own "unstable" id, the executable name.
3. `fastResults` is what makes `SpeechTranscriber` stream, and it costs accuracy. Two transcribers in one analyzer slow the fast one down.
4. Neither transcriber reliably finalizes during silence. Call `finalize(through: nil)` on end of turn.
5. `prepareToAnalyze` cold takes 0.5–2.4 s. Do it at launch, use `modelRetention: .processLifetime`, and keep one warm analyzer ready.
6. Lazy globals: with `-parse-as-library`, globals are initialized on first use. `uptimeNs() - t0` evaluated `uptimeNs()` first, then initialized `t0`, so the subtraction underflowed and **trapped**. Read the global first.
7. The `sun_path` 104-byte limit (5.10).
8. Carbon modifier hotkeys can't be tested with synthetic events (5.5). Synthetic ⌥Space reached the frontmost app (Dia) during one probe run, so it may have typed a non-breaking space there.
9. `.cgSessionEventTap` leaves the window-under-pointer fields at 0. Use `.cgAnnotatedSessionEventTap`.
10. `NSApp.isActive` turns true when a non-activating panel is key (5.1).
11. `AVSpeechSynthesizer.write` delivered more than one empty end buffer. Resuming a continuation on each one crashed ("SWIFT TASK CONTINUATION MISUSE").
12. A piped stdout is buffered, so a crash loses the output. Use `setvbuf(stdout, nil, _IONBF, 0)` in probes, and read crash reports in `~/Library/Logs/DiagnosticReports/<name>-*.ips`.
13. TCC prompts from a CLI are attributed to the terminal host app, and CLI runs inherit its grants. Bundle behaviour can only be judged from a LaunchServices launch (`open`).
14. zsh doesn't word-split unquoted variables (`$mode` with spaces). Use `${=mode}` or arrays in build scripts.
15. The user was actively typing during the probes. Never post modifier keys or Esc from automated tests on a live session.

## 11. Probe index (`docs/reference/apple-probes/`)

| File | What it shows | Status |
|---|---|---|
| `build.sh` | builds every probe and `Wingsuit.app` with the overlay; ad-hoc unless `SIGN_ID` is set | verified |
| `stt_stream.swift` | real-time-paced streaming into SpeechTranscriber/DictationTranscriber, latency metrics; flags `--preset`, `--dictation`, `--dual`, `--context`, `--lead/--trail`, `--finalize-delay`, `--runs` | verified |
| `speech_info.swift` | availability, locales, asset status, formats | verified |
| `speech_install.swift` | AssetInventory install with progress | verified |
| `speech_misc.swift` | locale mapping; wrong-format crash (expected to trap) | verified |
| `speech_auth.swift` | auth status; `--request-speech` / `--request-mic` **prompt** | verified (speech) |
| `shell_ui.swift` | status item, panel + SwiftUI, overlays, event tap, hotkey, double-tap; `--selftest` posts events (see header) | verified |
| `panel_activation.swift` | key panel vs frontmost app | verified |
| `hotkey_f19.swift` | Carbon hotkey press/release with both event targets | verified |
| `hotkey_modifiers_and_tap_fields.swift` | modifier hotkeys vs synthetic events; session vs annotated tap fields (posts modifiers: see header) | verified |
| `services.swift` | clock, conversion, Vision (both APIs), TTS, Unix socket (POSIX + NWConnection); `--mic` runs a live tap (**prompts**) | verified except `--mic` |
| `tap_isolation.swift` | Swift 6 runtime trap for isolated tap closures (`--isolated`) | verified |
| `bundle_probe.swift` | runs inside the app: identity, DR, TCC preflights, child-process attribution, transcription | verified |
| `bundle_tap.swift`, `post_move.swift` | mouse-only tap inside an ungranted bundle | verified (0 events) |
| `perms.swift` | TCC preflight states for the current responsible process | verified |
| `bundle/Info.plist`, `bundle/entitlements.plist` | bundle metadata and hardened-runtime mic entitlement | verified with `plutil` and `codesign` |
