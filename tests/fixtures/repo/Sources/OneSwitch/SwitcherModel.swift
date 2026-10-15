import Foundation

/// The model backing the window switcher: a checked-in corpus for the hermetic
/// relevance suite.
public struct SwitcherModel {
    public let windows: [String]

    public init(windows: [String]) {
        self.windows = windows
    }
}
