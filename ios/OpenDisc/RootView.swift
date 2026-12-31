import SwiftUI

struct RootView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Group {
            if model.isRestoring {
                ProgressView("Opening OpenDisc…")
                    .accessibilityLabel("Opening OpenDisc")
            } else if model.isSignedIn {
                NavigationStack(path: Bindable(model).path) {
                    HomeView()
                        .navigationDestination(for: AppRoute.self) { route in
                            switch route {
                            case .setup:
                                SetupFlowView()
                            case .join:
                                JoinRoundView()
                            case .round(let roundID):
                                RoundPlayView(roundID: roundID)
                            }
                        }
                }
            } else {
                LoginView()
            }
        }
    }
}
