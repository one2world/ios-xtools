//! Optional external symbol/owner sidecar.
//!
//! The memgraph does not carry the binary's CFBundle owner names and may not
//! carry Apple-equivalent C++/Swift demangling.  A caller can supply a
//! backup table keyed by absolute PC:
//!
//! ```text
//! # comments allowed
//! name<TAB>0x18c5f5834<TAB>full name<TAB>display name
//! owner<TAB>Foundation<TAB>com.apple.Foundation
//! ```
//!
//! `name` overrides both the display and full name for that PC; an empty
//! display field means "same as full".  `owner` maps an image basename/path
//! tail (the call-tree label) to the allEvents/call-tree owner label.
//! Missing entries fall back to the memgraph signature/image table.

use std::collections::HashMap;
#[cfg(test)]
use anyhow::{anyhow, Context, Result};
#[cfg(test)]
use std::path::Path;

#[derive(Debug, Default)]
pub struct Sidecar {
    names: HashMap<u64, (String, String)>,
    owners: HashMap<String, String>,
    contents: HashMap<(u64, u64), String>,
}

impl Sidecar {
    pub fn from_tsv_overrides(tsv: &xsym::TsvOverrides) -> Option<Sidecar> {
        if tsv.pc_names.is_empty() && tsv.owners.is_empty() && tsv.contents.is_empty() {
            return None;
        }
        Some(Sidecar {
            names: tsv.pc_names.clone(),
            owners: tsv.owners.clone(),
            contents: tsv.contents.clone(),
        })
    }

    #[cfg(test)]
    pub fn load(path: &Path) -> Result<Sidecar> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("unable to read symbol sidecar: {}", path.display()))?;
        let mut sidecar = Sidecar::default();
        for (lineno, line) in text.lines().enumerate() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            match fields.as_slice() {
                ["name", pc, full, display] => {
                    let pc = parse_pc(pc)
                        .ok_or_else(|| anyhow!("line {}: bad PC '{}'", lineno + 1, pc))?;
                    let display = if display.is_empty() { *full } else { *display };
                    sidecar.names.insert(pc, (full.to_string(), display.to_string()));
                }
                ["owner", image, owner] => {
                    sidecar.owners.insert(image.to_string(), owner.to_string());
                }
                ["content", pc, text] => {
                    let pc = parse_pc(pc)
                        .ok_or_else(|| anyhow!("line {}: bad PC '{}'", lineno + 1, pc))?;
                    sidecar.contents.insert((pc, 0), text.to_string());
                }
                ["content", pc, size, text] => {
                    let pc = parse_pc(pc)
                        .ok_or_else(|| anyhow!("line {}: bad PC '{}'", lineno + 1, pc))?;
                    let size = parse_pc(size)
                        .ok_or_else(|| anyhow!("line {}: bad size '{}'", lineno + 1, size))?;
                    sidecar.contents.insert((pc, size), text.to_string());
                }
                _ => {
                    return Err(anyhow!(
                        "line {}: expected name<TAB>pc<TAB>full<TAB>display or owner<TAB>image<TAB>owner",
                        lineno + 1
                    ))
                }
            }
        }
        Ok(sidecar)
    }

    pub fn name(&self, pc: u64) -> Option<&(String, String)> {
        self.names.get(&pc)
    }

    /// Owner label for an image basename/path tail.
    pub fn owner(&self, image_tail: &str) -> Option<&str> {
        self.owners.get(image_tail).map(String::as_str)
    }

    pub fn owners(&self) -> &HashMap<String, String> {
        &self.owners
    }

    pub fn content(&self, pc: u64, size: u64) -> Option<&str> {
        self.contents
            .get(&(pc, size))
            .or_else(|| self.contents.get(&(pc, 0)))
            .map(String::as_str)
    }
}

#[cfg(test)]
fn parse_pc(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_and_owners() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("sidecar-test-{}.tsv", std::process::id()));
        std::fs::write(
            &path,
            "# c\nname\t0x1000\tvoid f()\tvoid f()\nowner\tFoo\tcom.example.foo\n",
        )
        .unwrap();
        let s = Sidecar::load(&path).unwrap();
        assert_eq!(s.name(0x1000).unwrap().0, "void f()");
        assert_eq!(s.owner("Foo"), Some("com.example.foo"));
        std::fs::write(
            &path,
            "name\t0x1000\tvoid f()\tvoid f()\ncontent\t0x1000\tCFData  ObjC  CoreFoundation\n",
        )
        .unwrap();
        let s = Sidecar::load(&path).unwrap();
        assert_eq!(s.content(0x1000, 0), Some("CFData  ObjC  CoreFoundation"));
        let _ = std::fs::remove_file(path);
    }
}
