//! Systemberechtigungen für Bildschirm und Steuerung.
//! macOS: Bildschirmaufnahme + Bedienungshilfen (für Maus/Tastatur).
//! Windows/Linux: keine Abfrage nötig (Wayland fragt selbst über das Portal).

pub const SCREEN_HINT: &str = "Auf dem Mac fehlt die Berechtigung „Bildschirmaufnahme“ für Lifeline. \
    Die Person am Gerät muss sie unter Systemeinstellungen › Datenschutz & Sicherheit › \
    Bildschirm- & Systemaudioaufnahme erlauben.";
pub const INPUT_HINT: &str = "Auf dem Mac fehlt die Berechtigung „Bedienungshilfen“ für Lifeline – \
    Maus und Tastatur kommen nicht an. Die Person am Gerät muss sie unter Systemeinstellungen › \
    Datenschutz & Sicherheit › Bedienungshilfen erlauben.";

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        pub fn CGPreflightScreenCaptureAccess() -> bool;
        pub fn CGRequestScreenCaptureAccess() -> bool;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        pub fn AXIsProcessTrusted() -> u8;
        pub fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
        pub static kAXTrustedCheckOptionPrompt: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        pub static kCFBooleanTrue: *const c_void;
        pub static kCFTypeDictionaryKeyCallBacks: u8;
        pub static kCFTypeDictionaryValueCallBacks: u8;
        pub fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        pub fn CFRelease(cf: *const c_void);
    }
}

pub fn screen_allowed() -> bool {
    #[cfg(target_os = "macos")]
    // SAFETY: einfache Abfrage ohne Argumente
    return unsafe { mac::CGPreflightScreenCaptureAccess() };
    #[cfg(not(target_os = "macos"))]
    true
}

/// Zeigt (einmalig) die Systemabfrage für die Bildschirmaufnahme
pub fn request_screen() {
    #[cfg(target_os = "macos")]
    // SAFETY: einfache Abfrage ohne Argumente
    unsafe {
        mac::CGRequestScreenCaptureAccess();
    }
}

pub fn input_allowed() -> bool {
    #[cfg(target_os = "macos")]
    // SAFETY: einfache Abfrage ohne Argumente
    return unsafe { mac::AXIsProcessTrusted() != 0 };
    #[cfg(not(target_os = "macos"))]
    true
}

/// Zeigt die Systemabfrage für Bedienungshilfen (macOS)
pub fn request_input() {
    #[cfg(target_os = "macos")]
    // SAFETY: Wörterbuch mit einem Eintrag nach CoreFoundation-Regeln, danach freigegeben
    unsafe {
        use std::ffi::c_void;
        let keys = [mac::kAXTrustedCheckOptionPrompt];
        let values = [mac::kCFBooleanTrue];
        let dict = mac::CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &mac::kCFTypeDictionaryKeyCallBacks as *const u8 as *const c_void,
            &mac::kCFTypeDictionaryValueCallBacks as *const u8 as *const c_void,
        );
        if !dict.is_null() {
            mac::AXIsProcessTrustedWithOptions(dict);
            mac::CFRelease(dict);
        }
    }
}

/// Öffnet die passende Seite der Systemeinstellungen
pub fn open_settings(kind: &str) {
    #[cfg(target_os = "macos")]
    {
        let pane = match kind {
            "input" => "Privacy_Accessibility",
            _ => "Privacy_ScreenCapture",
        };
        let _ = std::process::Command::new("open")
            .arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}"))
            .spawn();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = kind;
}

#[derive(serde::Serialize)]
pub struct Permissions {
    pub needed: bool,
    pub screen: bool,
    pub input: bool,
}

pub fn status() -> Permissions {
    Permissions { needed: cfg!(target_os = "macos"), screen: screen_allowed(), input: input_allowed() }
}
