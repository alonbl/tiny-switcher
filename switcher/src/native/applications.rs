use crate::model::SessionGeneration;
use objc::runtime::{BOOL, Class, Object, YES};
use objc::{msg_send, sel, sel_impl};
use std::ffi::c_void;

use crate::{Event, emit, favicons::Browser};
use anyhow::{Context, Result, ensure};
use core_foundation::{base::TCFType, string::CFString};

pub(super) type Id = *mut Object;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

pub(super) fn class(name: &str) -> Result<&'static Class> {
    Class::get(name).with_context(|| format!("AppKit class {name} is unavailable"))
}

pub(super) fn workspace() -> Result<Id> {
    let class = class("NSWorkspace")?;
    let workspace: Id = unsafe { msg_send![class, sharedWorkspace] };
    ensure!(!workspace.is_null(), "NSWorkspace unavailable");
    Ok(workspace)
}

pub(super) fn string(value: Id) -> String {
    if value.is_null() {
        return String::new();
    }
    unsafe { CFString::wrap_under_get_rule(value.cast()) }.to_string()
}

#[derive(Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub pid: i32,
    pub name: String,
    pub hidden: bool,
    pub browser: Option<Browser>,
}

pub(super) fn valid_pid(pid: i32) -> Option<i32> {
    (pid > 0).then_some(pid)
}

pub(super) unsafe fn application_pid(app: Id) -> Option<i32> {
    valid_pid(unsafe { msg_send![app, processIdentifier] })
}

pub fn apps() -> Result<Vec<AppInfo>> {
    let workspace = workspace()?;
    unsafe {
        let apps: Id = msg_send![workspace, runningApplications];
        ensure!(
            !apps.is_null(),
            "NSWorkspace returned no applications array"
        );
        let count: usize = msg_send![apps, count];
        let mut result = Vec::new();
        for i in 0..count {
            let app: Id = msg_send![apps, objectAtIndex: i];
            let policy: isize = msg_send![app, activationPolicy];
            if policy != 0 {
                continue;
            }
            let Some(pid) = application_pid(app) else {
                continue;
            };
            let name: Id = msg_send![app, localizedName];
            let hidden: BOOL = msg_send![app, isHidden];
            let bundle_id: Id = msg_send![app, bundleIdentifier];
            let name = string(name);
            result.push(AppInfo {
                pid,
                name: if super::blank_label(&name) {
                    format!("Application {pid}")
                } else {
                    name
                },
                hidden: hidden == YES,
                browser: Browser::from_bundle_id(&string(bundle_id)),
            });
        }
        Ok(result)
    }
}

pub fn frontmost() -> Result<Option<i32>> {
    let workspace = workspace()?;
    unsafe {
        let app: Id = msg_send![workspace, frontmostApplication];
        if app.is_null() {
            return Ok(None);
        }
        Ok(application_pid(app))
    }
}

pub(super) fn is_finder(pid: i32) -> Result<bool> {
    let application_class = class("NSRunningApplication")?;
    unsafe {
        let app: Id = msg_send![application_class, runningApplicationWithProcessIdentifier: pid];
        if app.is_null() {
            return Ok(false);
        }
        let bundle: Id = msg_send![app, bundleIdentifier];
        Ok(string(bundle) == "com.apple.finder")
    }
}

pub fn reopen(pid: i32, generation: SessionGeneration) -> Result<()> {
    let application_class = class("NSRunningApplication")?;
    let workspace = workspace()?;
    unsafe {
        let app: Id = msg_send![application_class, runningApplicationWithProcessIdentifier: pid];
        ensure!(!app.is_null(), "Application {pid} has exited");
        let url: Id = msg_send![app, bundleURL];
        ensure!(
            !url.is_null(),
            "Application {pid} has no bundle URL to reopen"
        );
        let configuration: Id = msg_send![class("NSWorkspaceOpenConfiguration")?, configuration];
        ensure!(
            !configuration.is_null(),
            "Cannot create application launch configuration"
        );
        let completion = block2::RcBlock::new(move |app: *mut c_void, error: *mut c_void| {
            let error = error.cast::<Object>();
            let error = if !error.is_null() {
                let description: Id = msg_send![error, localizedDescription];
                Some(format!(
                    "Cannot reopen application {pid}: {}",
                    string(description)
                ))
            } else if app.is_null() {
                Some(format!(
                    "Reopening application {pid} returned no application"
                ))
            } else {
                None
            };
            emit(Event::ReopenFinished(generation, error));
        });
        // Use the application API, not a generic file/URL open of the app bundle.
        let _: () = msg_send![workspace,
            openApplicationAtURL: url
            configuration: configuration
            completionHandler: &*completion
        ];
    }
    Ok(())
}

pub fn quit(pid: i32) -> Result<()> {
    let application_class = class("NSRunningApplication")?;
    unsafe {
        let app: Id = msg_send![application_class, runningApplicationWithProcessIdentifier: pid];
        ensure!(!app.is_null(), "Application {pid} has exited");
        let accepted: BOOL = msg_send![app, terminate];
        ensure!(
            accepted == YES,
            "Application {pid} refused the quit request"
        );
    }
    Ok(())
}
