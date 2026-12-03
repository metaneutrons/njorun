//! Recovery measurement prototype: bounded GitHub release selection and signed manifests.
#[path = "../../../crates/management/src/firmware.rs"]
pub mod firmware;
use serde_json::Value;
pub mod display;

pub const REPOSITORY: &str = "https://github.com/metaneutrons/njorun/releases/download/";
pub const RELEASES: &str = "https://api.github.com/repos/metaneutrons/njorun/releases?per_page=6";
pub const MAX_CATALOG: usize = 192 * 1024;
pub const LAYOUT: &str = "d1001-recovery-measurement-only";

pub fn catalog(bytes: &[u8]) -> Result<Vec<Release>, String> {
    releases(bytes).map_err(str::to_owned)
}

#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
    pub manifest: String,
    pub signature: String,
    pub assets: Vec<(String, String)>,
}

fn releases(bytes: &[u8]) -> Result<Vec<Release>, &'static str> {
    if bytes.len() > MAX_CATALOG {
        return Err("Release list too large");
    }
    let raw: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid release list")?;
    let entries = raw.as_array().ok_or("Invalid release list")?;
    if entries.len() > 6 {
        return Err("Too many releases");
    }
    let mut result = Vec::new();
    for entry in entries {
        if entry["draft"] != false {
            continue;
        }
        let Some(tag) = entry["tag_name"].as_str() else {
            continue;
        };
        if tag.is_empty()
            || tag.len() > 64
            || !tag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            continue;
        }
        let mut assets = Vec::new();
        let Some(items) = entry["assets"].as_array() else {
            continue;
        };
        if items.len() > 32 {
            continue;
        }
        let prefix = format!("{REPOSITORY}{tag}/");
        for item in items {
            if let (Some(name), Some(url)) =
                (item["name"].as_str(), item["browser_download_url"].as_str())
                && !name.is_empty()
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                && url == format!("{prefix}{name}")
            {
                assets.push((name.to_owned(), url.to_owned()));
            }
        }
        let manifest = assets
            .iter()
            .find(|(n, _)| n == "manifest.json")
            .map(|(_, u)| u.clone());
        let signature = assets
            .iter()
            .find(|(n, _)| n == "manifest.json.sig")
            .map(|(_, u)| u.clone());
        if let (Some(manifest), Some(signature)) = (manifest, signature) {
            result.push(Release {
                tag: tag.to_owned(),
                manifest,
                signature,
                assets,
            });
        }
    }
    Ok(result)
}

/// Space remaining after two erase-aligned recovery slots and unchanged low-flash metadata.
pub fn main_budget(recovery_bytes: u64) -> Option<(u64, u64)> {
    let slot = recovery_bytes.checked_add(0xffff)? & !0xffff;
    let reserved = slot.checked_mul(2)?.checked_add(0x20000)?;
    let main = (16_u64 * 1024 * 1024).checked_sub(reserved)?;
    Some((slot, main))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn catalogs_are_bounded_and_only_exact_repository_assets_are_accepted() {
        let prefix = format!("{REPOSITORY}v1/");
        let asset = |name: &str, url: String| json!({"name":name,"browser_download_url":url});
        let mut value = json!([{"draft":false,"tag_name":"v1","assets":[asset("manifest.json",format!("{prefix}manifest.json")),asset("manifest.json.sig",format!("{prefix}manifest.json.sig"))]}]);
        assert_eq!(
            releases(&serde_json::to_vec(&value).unwrap())
                .unwrap()
                .len(),
            1
        );
        value[0]["assets"][0]["browser_download_url"] = json!("http://attacker/manifest.json");
        assert!(
            releases(&serde_json::to_vec(&value).unwrap())
                .unwrap()
                .is_empty()
        );
        assert!(releases(&vec![b' '; MAX_CATALOG + 1]).is_err());
        assert!(catalog(b"[]").unwrap().is_empty());
        assert!(catalog(br#"{"message":"API rate limit exceeded"}"#).is_err());
    }
    #[test]
    fn two_slots_are_rounded_up_and_must_fit() {
        assert_eq!(main_budget(1024 * 1024 + 1), Some((0x110000, 0xdc0000)));
        assert!(main_budget(u64::MAX).is_none());
        assert!(main_budget(u64::MAX - 0xffff).is_none());
        assert!(main_budget(9 * 1024 * 1024).is_none());
    }
}
