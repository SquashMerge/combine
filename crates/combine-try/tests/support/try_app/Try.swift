// A small app for the tests of combine-try (tests/real.rs). Its screen is one colour per scheme, with what it was
// started with, so that a picture of it can be told from any other. `--quit` has it end by itself.
import SwiftUI

@main
struct Try: App {
    init() {
        let given = CommandLine.arguments.dropFirst()
        print("started with \(given.joined(separator: " "))")
        fflush(stdout)
        if given.contains("--quit") {
            exit(3)
        }
    }

    var body: some Scene {
        WindowGroup { Screen() }
    }
}

struct Screen: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        ZStack {
            (scheme == .dark ? Color(red: 0, green: 0, blue: 0.6) : Color(red: 1, green: 0.8, blue: 0)).ignoresSafeArea()
            Text(CommandLine.arguments.dropFirst().joined(separator: " "))
        }
    }
}
