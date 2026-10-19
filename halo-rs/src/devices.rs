//! One device, whatever bus it came from.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Headset,
    Mouse,
    Keyboard,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Headset => "headset",
            Kind::Mouse => "mouse",
            Kind::Keyboard => "keyboard",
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
    /// Stable across polls: "bt:<mac>" or "hid:<vid><pid>".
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
}

impl Device {
    pub fn signature(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            self.key,
            self.name,
            self.level,
            self.charging,
            self.online,
            self.kind.as_str(),
            self.source.as_str(),
            self.stale
        )
    }
}

/// True when the two lists would look identical on screen.
pub fn same(a: &[Device], b: &[Device]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.signature() == y.signature())
}
