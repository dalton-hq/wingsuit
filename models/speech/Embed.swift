// Local sentence embeddings for the optional dialogue experiment.
// The input is one JSON string per line. Output is base64 Float32 or a failure marker.
import Foundation
import NaturalLanguage

guard let embedding = NLEmbedding.sentenceEmbedding(for: .english) else { exit(2) }
while let line = readLine() {
    if let text = try? JSONDecoder().decode(String.self, from: Data(line.utf8)),
       let values = embedding.vector(for: text), values.count == 512 {
        let bytes = values.map(Float.init).withUnsafeBytes { Data($0) }
        print(bytes.base64EncodedString())
    } else {
        print("?")
    }
    fflush(stdout)
}
