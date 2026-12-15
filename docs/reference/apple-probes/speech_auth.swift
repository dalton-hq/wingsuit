// WARNING: --request-speech shows a TCC prompt. From a CLI it is attributed to the *responsible*
// app (here the terminal host, com.t3tools.t3code), not to this binary. --request-mic likewise.
import Foundation
import Speech
import AVFoundation

print("speech auth before:", SFSpeechRecognizer.authorizationStatus().rawValue)
print("mic auth (AVCaptureDevice .audio):", AVCaptureDevice.authorizationStatus(for: .audio).rawValue, "(0 notDetermined,1 restricted,2 denied,3 authorized)")
print("AVAudioApplication.shared.recordPermission:", AVAudioApplication.shared.recordPermission.rawValue)
if CommandLine.arguments.contains("--request-speech") {
    let sem = DispatchSemaphore(value: 0)
    SFSpeechRecognizer.requestAuthorization { st in print("speech requestAuthorization ->", st.rawValue); sem.signal() }
    print("waited:", sem.wait(timeout: .now() + 15) == .success ? "callback" : "TIMEOUT")
}
if CommandLine.arguments.contains("--request-mic") {
    let sem = DispatchSemaphore(value: 0)
    AVCaptureDevice.requestAccess(for: .audio) { ok in print("mic requestAccess ->", ok); sem.signal() }
    print("waited:", sem.wait(timeout: .now() + 15) == .success ? "callback" : "TIMEOUT")
}
