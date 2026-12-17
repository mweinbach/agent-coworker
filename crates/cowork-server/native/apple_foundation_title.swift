import Foundation
#if canImport(FoundationModels)
import FoundationModels
#endif

// Status codes shared with crates/cowork-server/src/apple_title.rs.
private let statusGenerated: Int32 = 0
private let statusUnavailable: Int32 = 1
private let statusFailed: Int32 = 2

// Availability codes shared with crates/cowork-server/src/apple_title.rs.
private let availAvailable: Int32 = 0
private let availNotEnabled: Int32 = 1
private let availDeviceNotEligible: Int32 = 2
private let availModelNotReady: Int32 = 3
private let availUnsupportedOS: Int32 = 4
private let availUnknown: Int32 = 5

private let waitIntervalNanos: UInt64 = 100_000_000 // 100 ms
private let maxResponseTokens = 48

#if canImport(FoundationModels)
@available(macOS 26.0, *)
private func mapAvailability(_ availability: SystemLanguageModel.Availability) -> Int32 {
    switch availability {
    case .available:
        return availAvailable
    case .unavailable(let reason):
        switch reason {
        case .appleIntelligenceNotEnabled:
            return availNotEnabled
        case .deviceNotEligible:
            return availDeviceNotEligible
        case .modelNotReady:
            return availModelNotReady
        @unknown default:
            return availUnknown
        }
    @unknown default:
        return availUnknown
    }
}

@available(macOS 26.0, *)
private func makeTitleSchema() throws -> GenerationSchema {
    let schema = DynamicGenerationSchema(
        name: "SessionTitle",
        description: "A concise sidebar title summarizing a conversation starter.",
        properties: [
            DynamicGenerationSchema.Property(
                name: "title",
                description: "3 to 6 words, at most 60 characters, naming the specific task and subject without quotes or trailing punctuation.",
                schema: DynamicGenerationSchema(type: String.self)
            )
        ]
    )
    return try GenerationSchema(root: schema, dependencies: [])
}

@available(macOS 26.0, *)
private func waitForModelReady(model: SystemLanguageModel, waitTimeoutMs: UInt32) async -> Int32 {
    let deadline = Date().addingTimeInterval(Double(waitTimeoutMs) / 1000.0)
    while true {
        let code = mapAvailability(model.availability)
        if code != availModelNotReady || waitTimeoutMs == 0 || Date() >= deadline {
            return code
        }
        try? await Task.sleep(nanoseconds: waitIntervalNanos)
    }
}

private final class ResultBox: @unchecked Sendable {
    private let lock = NSLock()
    private var finished = false
    private var status: Int32 = statusFailed
    private var value: String?

    func complete(status: Int32, value: String?) {
        lock.lock()
        defer { lock.unlock() }
        guard !finished else { return }
        finished = true
        self.status = status
        self.value = value
    }

    func take() -> (Int32, String?) {
        lock.lock()
        defer { lock.unlock() }
        return (status, value)
    }
}
#endif

@_cdecl("cowork_apple_fm_availability")
public func coworkAppleFMAvailability() -> Int32 {
    #if canImport(FoundationModels)
    if #available(macOS 26.0, *) {
        return mapAvailability(SystemLanguageModel.default.availability)
    }
    return availUnsupportedOS
    #else
    return availUnsupportedOS
    #endif
}

@_cdecl("cowork_apple_fm_generate_title")
public func coworkAppleFMGenerateTitle(
    _ queryPtr: UnsafePointer<CChar>?,
    _ waitTimeoutMs: UInt32,
    _ genTimeoutMs: UInt32,
    _ outStatus: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<CChar>? {
    #if canImport(FoundationModels)
    guard let queryPtr = queryPtr else {
        outStatus?.pointee = statusFailed
        return nil
    }
    let query = String(cString: queryPtr).trimmingCharacters(in: .whitespacesAndNewlines)
    guard !query.isEmpty else {
        outStatus?.pointee = statusFailed
        return nil
    }
    guard #available(macOS 26.0, *) else {
        outStatus?.pointee = statusUnavailable
        return nil
    }

    let box = ResultBox()
    let semaphore = DispatchSemaphore(value: 0)
    let task = Task.detached(priority: .utility) {
        defer { semaphore.signal() }
        let model = SystemLanguageModel.default
        let availability = await waitForModelReady(model: model, waitTimeoutMs: waitTimeoutMs)
        guard availability == availAvailable else {
            box.complete(status: statusUnavailable, value: nil)
            return
        }
        if Task.isCancelled {
            box.complete(status: statusFailed, value: nil)
            return
        }
        do {
            let schema = try makeTitleSchema()
            let session = LanguageModelSession(
                model: model,
                instructions: "You write short sidebar titles (3 to 6 words, at most 60 characters) in the user's language. Summarize the topic and task of the message as a concise label. Preserve names and acronyms. Never answer the question. Return only the title label with no quotes, markdown, or trailing punctuation."
            )
            let prompt = "Write a concise 3 to 6 word sidebar title summarizing this user message:\n\n\"\"\"\n\(query)\n\"\"\""
            var options = GenerationOptions()
            options.maximumResponseTokens = maxResponseTokens
            let response = try await session.respond(
                to: prompt,
                schema: schema,
                options: options
            )
            let title = try response.content.value(String.self, forProperty: "title")
                .trimmingCharacters(in: .whitespacesAndNewlines)
            if title.isEmpty {
                box.complete(status: statusFailed, value: nil)
            } else {
                box.complete(status: statusGenerated, value: title)
            }
        } catch {
            box.complete(status: statusFailed, value: nil)
        }
    }

    let totalMs = Double(waitTimeoutMs) + Double(genTimeoutMs)
    let waitResult = semaphore.wait(timeout: .now() + totalMs / 1000.0)
    if waitResult == .timedOut {
        task.cancel()
        outStatus?.pointee = statusFailed
        return nil
    }

    let (status, value) = box.take()
    outStatus?.pointee = status
    guard status == statusGenerated, let title = value else {
        return nil
    }
    return strdup(title)
    #else
    outStatus?.pointee = statusUnavailable
    return nil
    #endif
}

@_cdecl("cowork_apple_fm_free_string")
public func coworkAppleFMFreeString(_ ptr: UnsafeMutablePointer<CChar>?) {
    free(ptr)
}