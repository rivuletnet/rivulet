import ServiceManagement

// `Contents/Helpers/login-item`: takes the app's login item back once the app is gone. The
// system keeps it for good, and lets only something with the app's identity remove it: this
// carries that, and the service runs it as the user when it leaves with the app
// (`crates/cli/src/service.rs`).
try SMAppService.mainApp.unregister()
