//! One device, whatever bus it came from.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Headset,
    Mouse,
    Keyboard,
    Gamepad,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Headset => "headset",
            Kind::Mouse => "mouse",
            Kind::Keyboard => "keyboard",
            Kind::Gamepad => "gamepad",
            Kind::Other => "other",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Bluetooth,
    Hid,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Bluetooth => "bluetooth",
            Source::Hid => "hid",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Device {
    /// Stable across polls: "bt:<mac>", "logitech:<unit>", "hid:<vid><pid>".
    pub key: String,
    pub name: String,
    pub level: u8,
    pub charging: bool,
    pub online: bool,
    pub kind: Kind,
    pub source: Source,
    /// The receiver is still in the tree but the device did not answer this
    /// poll: the last reading is kept and shown greyed.
    pub stale: bool,
    /// Set when the device only reports a coarse level, e.g. "约 50%（良好）".
    /// Shown instead of "NN%"; `level` still drives the bar.
    pub approx: String,
}

impl Device {
    pub fn signature(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.key,
            self.name,
            self.level,
            self.charging,
            self.online,
            self.kind.as_str(),
            self.source.as_str(),
            self.stale,
            self.approx
        )
    }
}

/// True when the two lists would look identical on screen.
pub fn same(a: &[Device], b: &[Device]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.signature() == y.signature())
}
