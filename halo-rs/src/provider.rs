//! The shape every vendor protocol implements.
//!
//! The Python version has ~30 of these; this is the same idea with a fraction
//! of the moving parts: a provider owns whatever state it needs between polls
//! and hands back a list of devices.

use crate::devices::Device;

pub trait Provider {
    /// The vendor, for `--scan` and diagnostics.
    fn name(&self) -> &'static str;

    /// Every device this vendor reports right now. A device that stopped
    /// answering may be returned greyed (`stale`) or left out entirely - the
    /// two providers that do the former are Logitech and Bluetooth.
    fn poll(&mut self) -> Vec<Device>;

    /// Lines for `--probe --verbose`; empty when there is nothing to say.
    fn diagnostics(&self) -> Vec<String> {
        Vec::new()
    }
}
