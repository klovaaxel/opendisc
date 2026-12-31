import SwiftUI

@main
struct OpenDiscApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(model)
                .task {
                    await model.restore()
                }
        }
    }
}
