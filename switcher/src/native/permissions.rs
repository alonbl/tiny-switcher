use accessibility_sys::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Permission {
    Accessibility,
    InputMonitoring,
}

impl Permission {
    pub fn request(self) {
        match self {
            Self::Accessibility => unsafe {
                let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
                let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
                AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
            },
            Self::InputMonitoring => unsafe {
                CGRequestListenEventAccess();
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    pub accessibility: bool,
    pub listen_access: bool,
}

impl Permissions {
    pub fn read() -> Self {
        Self {
            accessibility: unsafe { AXIsProcessTrusted() },
            listen_access: unsafe { CGPreflightListenEventAccess() },
        }
    }

    pub fn missing_permission(self, tap_unavailable: bool) -> Option<Permission> {
        if !self.accessibility {
            Some(Permission::Accessibility)
        } else if tap_unavailable && !self.listen_access {
            Some(Permission::InputMonitoring)
        } else {
            None
        }
    }

    pub fn missing_message(self, tap_unavailable: bool) -> Option<&'static str> {
        match self.missing_permission(tap_unavailable) {
            None => None,
            Some(Permission::Accessibility) => Some(
                "tiny-switcher needs your permission to switch windows. Choose \"Allow control of this Mac...\" in its menu bar menu.",
            ),
            Some(Permission::InputMonitoring) => Some(
                "Keyboard-event access is blocked for tiny-switcher. Use Input Monitoring settings in the menu bar.",
            ),
        }
    }
}
