import SwiftUI

struct LoginView: View {
    @Environment(AppModel.self) private var model
    @State private var isSigningIn = false

    var body: some View {
        VStack(spacing: 24) {
            Spacer()
            Text("OpenDisc")
                .font(.largeTitle.weight(.semibold))
                .accessibilityAddTraits(.isHeader)
            Text("Sign in to keep a hole-done card for your group.")
                .font(.body)
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            Button {
                isSigningIn = true
                Task {
                    await model.signIn()
                    isSigningIn = false
                }
            } label: {
                Text(isSigningIn ? "Signing in…" : "Sign in")
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .disabled(isSigningIn)
            .accessibilityHint("Opens WorkOS AuthKit for email, Apple, or Google.")
            if let authError = model.authError {
                Text(authError)
                    .foregroundStyle(.red)
                    .multilineTextAlignment(.center)
                    .accessibilityLabel("Sign in failed. \(authError)")
            }
            Spacer()
        }
        .padding(24)
    }
}
