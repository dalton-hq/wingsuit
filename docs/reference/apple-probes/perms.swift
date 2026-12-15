import Foundation
import ApplicationServices
import CoreGraphics
print("AXIsProcessTrusted:", AXIsProcessTrusted())
print("CGPreflightListenEventAccess (Input Monitoring):", CGPreflightListenEventAccess())
print("CGPreflightPostEventAccess (post events / Accessibility):", CGPreflightPostEventAccess())
print("CGPreflightScreenCaptureAccess (Screen Recording):", CGPreflightScreenCaptureAccess())
