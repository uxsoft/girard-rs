@_exported import GirardKitTesting

/// Collects values from a `@Sendable` callback.
actor Collector<T: Sendable> {
    private(set) var values: [T] = []

    func append(_ value: T) {
        values.append(value)
    }
}
