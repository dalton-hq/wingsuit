import Foundation

// Test entry point. Every suite runs in order; the exit code is non-zero if any test failed.
// Add new suites here.
let suites: [() -> Void] = [
    smokeTests,
    harnessTests,
    logTests,
    protoTests,
    reducerTests,
    placementTests,
    overlayGeometryTests,
    settingsTests,
    releaseFeedTests,
    updateTests,
    runtimeReuseTests,
    updaterFlowTests,
    editMenuTests,
    providerTests,
    localModelTests,
    cloudProviderTests,
    modelChoiceTests,
    hotkeyTests,
    audioTests,
    setupTests,
    diskInstallTests,
    glassTests,
    pillTests,
    pillFixTests,
    pillOrientationTests,
    panelCapTests,
    linkStatusTests,
    polishTests,
    designTests,
]
for suite in suites { suite() }
exit(Harness.finish())
