// The iOS 15/16 build's stand-in for the Live Activity bridge.
//
// The real bridge (ActivityBridge.swift) imports ActivityKit and AppIntents
// and is only meant for deployment targets at iOS 17.2 or later, where the
// Live Activity APIs exist. Compiling those imports into an app whose
// deployment target is iOS 15 risks autolinking frameworks that do not exist
// on iOS 15 (and requires App Intents metadata that iOS 15 cannot use).
//
// This file provides the same five C symbols that lib/platform/src/ios/live.rs
// declares, using only the Swift standard library and Darwin's C types (no
// Foundation, ActivityKit, or AppIntents). Supported returns false, so the
// Rust side takes its existing "Live Activities unavailable" path and never
// calls the other functions; they remain present for the linker and are safe
// no-ops.
//
// Keep these signatures byte-for-byte compatible with ActivityBridge.swift.

import Darwin

@_cdecl("tern_activity_supported")
public func tern_activity_supported() -> Bool {
	false
}

@_cdecl("tern_activity_start_or_update")
public func tern_activity_start_or_update(
	_ grant: UnsafePointer<CChar>, _ stateJSON: UnsafePointer<CChar>, _ alert: Bool, _ staleSeconds: UInt32
) -> Int32 {
	1 // unsupported
}

@_cdecl("tern_activity_end")
public func tern_activity_end(
	_ grant: UnsafePointer<CChar>, _ stateJSON: UnsafePointer<CChar>?, _ dismissSeconds: UInt32
) {}

@_cdecl("tern_activity_set_token_handler")
public func tern_activity_set_token_handler(
	_ handler: @escaping @convention(c) (UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> Void
) {}

@_cdecl("tern_activity_set_answer_handler")
public func tern_activity_set_answer_handler(
	_ handler: @escaping @convention(c) (
		UnsafePointer<CChar>, UnsafePointer<CChar>, UnsafePointer<CChar>
	) -> Void
) {}
