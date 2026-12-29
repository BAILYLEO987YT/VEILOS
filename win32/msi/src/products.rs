//! What Windows Installer keeps about the products it installed, where
//! Windows keeps it: each user's (and the PC's own) products, with their
//! features and components, in the registry.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::expr::{packed, unpacked};
use crate::win::{self, Key, HKCU, HKLM};

const DATA: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData";
const MACHINE: &str = "S-1-5-18";
pub const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

#[derive(Clone, Debug, PartialEq)]
pub struct Product {
    pub code: String,
    pub machine: bool,
    owner: String,
}

fn owner(machine: bool) -> String {
    if machine { MACHINE.to_string() } else { win::user_sid() }
}

/// The components' key of whoever `machine` says.
fn components(machine: bool) -> Key {
    Key::new(HKLM, alloc::format!("{DATA}\\{}\\Components", owner(machine)))
}

impl Product {
    pub fn new(code: &str, machine: bool) -> Product {
        Product { code: code.to_uppercase(), machine, owner: owner(machine) }
    }

    /// The product by this code, if it's installed.
    pub fn find(code: &str) -> Option<Product> {
        [true, false].into_iter().map(|m| Product::new(code, m)).find(|p| packed(code).is_some() && p.properties().open().is_some())
    }

    pub fn all() -> Vec<Product> {
        [true, false].into_iter().flat_map(|m| {
            Key::new(HKLM, alloc::format!("{DATA}\\{}\\Products", owner(m))).keys().into_iter()
                .filter_map(|k| unpacked(&k)).map(move |c| Product::new(&c, m))
        }).filter(|p| p.properties().open().is_some()).collect()
    }

    pub fn key(&self) -> Key {
        Key::new(HKLM, alloc::format!("{DATA}\\{}\\Products\\{}", self.owner, packed(&self.code).unwrap_or_default()))
    }
    pub fn properties(&self) -> Key {
        self.key().under("InstallProperties")
    }
    pub fn features_key(&self) -> Key {
        self.key().under("Features")
    }
    pub fn component_key(&self, id: &str) -> Key {
        components(self.machine).under(&packed(id).unwrap_or_default())
    }
    /// Where Add or remove programs looks.
    pub fn uninstall_key(&self) -> Key {
        Key::new(if self.machine { HKLM } else { HKCU }, alloc::format!("{UNINSTALL}\\{}", self.code))
    }
    /// What other programs look at: "Installer\Products" of the classes.
    pub fn class_key(&self) -> Key {
        self.installer("Products", &self.code)
    }
    pub fn upgrade_key(&self, upgrade_code: &str) -> Key {
        self.installer("UpgradeCodes", upgrade_code)
    }
    fn installer(&self, what: &str, code: &str) -> Key {
        Key::new(if self.machine { HKLM } else { HKCU }, alloc::format!("SOFTWARE\\Classes\\Installer\\{what}\\{}", packed(code).unwrap_or_default()))
    }

    pub fn property(&self, name: &str) -> String {
        self.properties().text(name).unwrap_or_default()
    }
    pub fn features(&self) -> Vec<String> {
        self.features_key().names()
    }
    /// Its components' codes.
    pub fn components(&self) -> Vec<String> {
        let me = packed(&self.code).unwrap_or_default();
        let all = components(self.machine);
        all.keys().into_iter().filter(|k| all.under(k).get(&me).is_some()).filter_map(|k| unpacked(&k)).collect()
    }
    /// Where its copy of the package is kept.
    pub fn cache(&self) -> String {
        let base = win::folder(if self.machine { 0x23 } else { 0x1C });
        alloc::format!("{base}Installer\\{}\\", self.code)
    }
}

/// Is a component there, whichever product has it?
pub fn has_component(id: &str, machine: bool) -> bool {
    packed(id).is_some_and(|p| components(machine).under(&p).names().iter().any(|n| !n.is_empty()))
}

/// Does another product have it than `code`?
pub fn others_have(id: &str, code: &str) -> bool {
    let (Some(id), me) = (packed(id), packed(code).unwrap_or_default()) else { return false };
    [true, false].into_iter().any(|m| components(m).under(&id).names().iter().any(|n| !n.eq_ignore_ascii_case(&me)))
}

/// A component's key path, for a product or whichever has it.
pub fn component_path(id: &str, code: Option<&str>) -> Option<String> {
    let id = packed(id)?;
    let me = code.and_then(packed);
    [true, false].into_iter().find_map(|m| {
        let k = components(m).under(&id);
        k.names().into_iter().find(|n| me.as_ref().is_none_or(|c| n.eq_ignore_ascii_case(c))).and_then(|n| k.text(&n))
    })
}

/// The products with this upgrade code.
pub fn related(upgrade_code: &str) -> Vec<Product> {
    [true, false].into_iter().flat_map(|m| {
        Product::new("", m).upgrade_key(upgrade_code).names().into_iter().filter_map(|n| unpacked(&n)).filter_map(|c| Product::find(&c))
    }).collect()
}
