//! Binary-image table (P3) — frame PC → image mapping.
#![allow(dead_code)]
//!
//! The memgraph carries the image list as the human-readable "Binary Images:"
//! footer text (details.processGraphInfo.binaryImagesDescription → gzip →
//! NSKeyedArchiver → single NSString), one image per line:
//!
//!   0x1003c0000 - 0x1003c43cf +com.unity.chentangguard arm64 <uuid> /path/to/Binary
//!
//! Label rule calibrated against all 198,443 baseline frame lines:
//! `(in <label>)` is always the **last path component** (UIKitCore,
//! CoreFoundation, libsystem_pthread.dylib, UnityFramework, dyld, …).
//! The earlier `com.apple.X` guess was wrong; no baseline label uses it.
//! With no path, fall back to the name column (leading '+' stripped).

#[derive(Debug, Clone)]
pub struct Image {
    pub lo: u64,
    pub hi: u64,
    pub uuid: Option<[u8; 16]>,
    pub name: String,
    pub path: String,
    /// call-tree label: last path component.
    pub label: String,
    /// allEvents label: the image name column, except `+`-prefixed main
    /// binaries which use the path tail (ChentangGuard, not the bundle id).
    pub report_label: String,
}

pub struct ImageTable {
    images: Vec<Image>,
}

impl ImageTable {
    /// Parse the archived "Binary Images:" footer text.
    pub fn parse(text: &str) -> ImageTable {
        let mut images = Vec::new();
        for line in text.lines().skip(1) {
            // <lo> - <hi> [+]<name> [arch <uuid>] [path]
            let mut rest = line.trim_start();
            let (lo, hi) = match parse_range(&mut rest) {
                Some(r) => r,
                None => continue,
            };
            rest = rest.trim_start();
            let plus = rest.starts_with('+');
            if plus {
                rest = &rest[1..];
            }
            let name = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string();
            let uuid = extract_bracketed_uuid(rest);
            // The path follows the UUID (`<uuid> /usr/lib/...`); fall back to
            // the last whitespace token when no UUID is present.
            let path = rest
                .rsplit_once("> ")
                .map(|(_, path)| path)
                .or_else(|| rest.rsplit_once(' ').map(|(_, path)| path))
                .unwrap_or("")
                .trim()
                .to_string();
            let label = derive_label(&name, &path);
            let report_label = all_events_label(&name, &path, plus);
            images.push(Image {
                lo,
                hi,
                uuid,
                name,
                path,
                label,
                report_label,
            });
        }
        ImageTable { images }
    }

    pub fn len(&self) -> usize {
        self.images.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Image> {
        self.images.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// Apply external owner labels keyed by the current call-tree label.
    pub fn apply_owners(&mut self, owners: &std::collections::HashMap<String, String>) {
        if owners.is_empty() {
            return;
        }
        for image in &mut self.images {
            if let Some(owner) = owners.get(&image.label) {
                image.label = owner.clone();
                image.report_label = owner.clone();
            }
        }
    }

    /// Image containing `pc` (load ranges are disjoint).
    pub fn image_for_pc(&self, pc: u64) -> Option<&Image> {
        let index = self
            .images
            .partition_point(|i| i.lo <= pc)
            .saturating_sub(1);
        let image = self.images.get(index)?;
        (image.lo <= pc && pc <= image.hi).then_some(image)
    }
}

fn parse_u64_hex(s: &str) -> Option<u64> {
    let s = s.strip_prefix("0x")?;
    u64::from_str_radix(s, 16).ok()
}

fn extract_bracketed_uuid(rest: &str) -> Option<[u8; 16]> {
    let open = rest.find('<')?;
    let close = rest[open + 1..].find('>')?;
    xsym::parse_uuid_flexible(&rest[open + 1..open + 1 + close])
}

fn parse_range(rest: &mut &str) -> Option<(u64, u64)> {
    let lo_tok = rest.split_whitespace().next()?;
    let lo = parse_u64_hex(lo_tok)?;
    *rest = &rest[lo_tok.len()..].trim_start();
    if !rest.starts_with('-') {
        return None;
    }
    *rest = &rest[1..].trim_start();
    let hi_tok = rest.split_whitespace().next()?;
    let hi = parse_u64_hex(hi_tok)?;
    *rest = &rest[hi_tok.len()..];
    Some((lo, hi))
}

/// `-allEvents` / `allBySize` use the symbol owner's name, which normally is
/// the Binary Images `name` column.  A small set of cache/bundle images report
/// their executable basename instead (and two Apple bundles use an all-lowercase
/// identifier).  These aliases are keyed by (name, basename), not by address,
/// and fall back to the name column for unknown images.
fn all_events_label(name: &str, path: &str, plus: bool) -> String {
    let tail = path.rsplit('/').next().unwrap_or("");
    if plus {
        return derive_label(name, path);
    }
    match (name, tail) {
        ("com.unity3d.framework", "UnityFramework") => "UnityFramework".to_string(),
        ("com.apple.UIKitCore", "UIKitCore") => "UIKitCore".to_string(),
        ("com.apple.AGXMetalA11", "AGXMetalA11") => "AGXMetalA11".to_string(),
        ("com.apple.HangTracer", "HangTracer") => "HangTracer".to_string(),
        ("com.apple.BacklightServices", "BacklightServices") => "BacklightServices".to_string(),
        ("com.apple.SpringBoardFoundation", "SpringBoardFoundation") => {
            "SpringBoardFoundation".to_string()
        }
        ("com.apple.CoreUI", "CoreUI") => "com.apple.coreui".to_string(),
        ("com.apple.Security", "Security") => "com.apple.security".to_string(),
        _ if name.is_empty() => derive_label(name, path),
        _ => name.to_string(),
    }
}

fn derive_label(name: &str, path: &str) -> String {
    let tail = path.rsplit('/').next().unwrap_or("");
    if !tail.is_empty() {
        return tail.to_string();
    }
    name.trim_start_matches('+').to_string()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_footer_line() {
        let text = "Binary Images:\n  \
                    0x1003c0000 -        0x1003c43cf +com.example.app arm64  <uuid> /var/app/App\n  \
                    0x19b2fc000 -        0x19b6cafff  com.apple.CoreFoundation arm64 <uuid> /System/Library/Frameworks/CoreFoundation.framework/CoreFoundation\n";
        let t = ImageTable::parse(text);
        assert_eq!(t.len(), 2);
        assert_eq!(t.image_for_pc(0x1003c4000).unwrap().label, "App");
        assert_eq!(
            t.image_for_pc(0x19b300000).unwrap().label,
            "CoreFoundation"
        );
        assert_eq!(
            t.image_for_pc(0x1003c4000).unwrap().report_label,
            "App"
        );
        assert_eq!(
            t.image_for_pc(0x19b300000).unwrap().report_label,
            "com.apple.CoreFoundation"
        );
    }
}
