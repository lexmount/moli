//! The operating-system and vendor identity a User-Agent string implies.
//!
//! This is the single source for every value that must agree with the UA:
//! `navigator.platform`, `navigator.vendor`, `navigator.userAgentData` and the
//! `Sec-CH-UA-*` request headers. Values follow what real Chrome reports on
//! that OS. Where the (reduced) UA carries no information — the macOS and
//! Linux OS versions, the Apple CPU — the constants below are typical current
//! values, not facts about any host.

use crate::window_surface::{
    DEFAULT_NAVIGATOR_PLATFORM, DEFAULT_NAVIGATOR_VENDOR, DEFAULT_SEC_CH_UA_ARCH,
    DEFAULT_SEC_CH_UA_BITNESS, DEFAULT_SEC_CH_UA_FORM_FACTORS, DEFAULT_SEC_CH_UA_MODEL,
    DEFAULT_SEC_CH_UA_PLATFORM, DEFAULT_SEC_CH_UA_PLATFORM_VERSION, DEFAULT_SEC_CH_UA_WOW64,
};

/// Chrome on macOS reports the real OS version even though its UA is frozen
/// at `Mac OS X 10_15_7`.
const MACOS_PLATFORM_VERSION: &str = "15.5.0";
/// Chrome on Linux reports the kernel version.
const LINUX_PLATFORM_VERSION: &str = "6.8.0";
const APPLE_VENDOR: &str = "Apple Computer, Inc.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserAgentPlatform {
    /// `navigator.platform`.
    pub navigator_platform: String,
    /// `Sec-CH-UA-Platform` / `userAgentData.platform`.
    pub platform: String,
    pub platform_version: String,
    pub architecture: String,
    pub bitness: String,
    pub model: String,
    pub mobile: bool,
    pub wow64: bool,
    pub form_factors: Vec<String>,
}

impl UserAgentPlatform {
    /// What Moli ships for its default Windows UA; also the fallback when a UA
    /// names no recognisable OS, preserving the pre-derivation behaviour.
    pub fn windows_default() -> Self {
        Self {
            navigator_platform: DEFAULT_NAVIGATOR_PLATFORM.to_owned(),
            platform: unquote(DEFAULT_SEC_CH_UA_PLATFORM),
            platform_version: unquote(DEFAULT_SEC_CH_UA_PLATFORM_VERSION),
            architecture: unquote(DEFAULT_SEC_CH_UA_ARCH),
            bitness: unquote(DEFAULT_SEC_CH_UA_BITNESS),
            model: unquote(DEFAULT_SEC_CH_UA_MODEL),
            mobile: false,
            wow64: DEFAULT_SEC_CH_UA_WOW64 == "?1",
            form_factors: DEFAULT_SEC_CH_UA_FORM_FACTORS
                .split(',')
                .map(unquote)
                .filter(|value| !value.is_empty())
                .collect(),
        }
    }
}

/// Structured-header string to its plain value (`"x86"` to `x86`).
fn unquote(value: &str) -> String {
    value.trim().trim_matches('"').to_owned()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// The first parenthesised UA comment, e.g. `Windows NT 10.0; Win64; x64`.
fn system_comment(user_agent: &str) -> Option<&str> {
    let start = user_agent.find('(')? + 1;
    let end = start + user_agent[start..].find(')')?;
    Some(&user_agent[start..end])
}

/// `None` when the UA names no OS this table knows.
pub fn user_agent_platform(user_agent: &str) -> Option<UserAgentPlatform> {
    let system = system_comment(user_agent)?;
    let tokens: Vec<&str> = system.split(';').map(str::trim).collect();
    let has = |needle: &str| tokens.iter().any(|token| token.contains(needle));
    let desktop = |navigator_platform: &str,
                   platform: &str,
                   platform_version: String,
                   (architecture, bitness): (&str, &str)| UserAgentPlatform {
        navigator_platform: navigator_platform.to_owned(),
        platform: platform.to_owned(),
        platform_version,
        architecture: architecture.to_owned(),
        bitness: bitness.to_owned(),
        model: String::new(),
        mobile: false,
        wow64: false,
        form_factors: strings(&["Desktop"]),
    };

    // Apple mobile first: their UAs also say "like Mac OS X".
    for device in ["iPhone", "iPad", "iPod"] {
        if tokens
            .first()
            .is_some_and(|token| token.starts_with(device))
        {
            return Some(UserAgentPlatform {
                navigator_platform: device.to_owned(),
                platform: "iOS".to_owned(),
                platform_version: ios_version(system).unwrap_or_default(),
                architecture: "arm".to_owned(),
                bitness: "64".to_owned(),
                model: String::new(),
                mobile: device != "iPad",
                wow64: false,
                form_factors: strings(&[if device == "iPad" { "Tablet" } else { "Mobile" }]),
            });
        }
    }
    if let Some(index) = tokens.iter().position(|token| token.starts_with("Android")) {
        let mobile = user_agent.contains(" Mobile");
        // The reduced UA's model is the placeholder "K"; real Chrome sends the
        // device model, which a UA alone cannot supply.
        let model = tokens
            .get(index + 1)
            .filter(|model| **model != "K")
            .map(|model| model.split(" Build/").next().unwrap_or(model).to_owned())
            .unwrap_or_default();
        return Some(UserAgentPlatform {
            navigator_platform: "Linux armv81".to_owned(),
            platform: "Android".to_owned(),
            platform_version: dotted_version(
                tokens[index].trim_start_matches("Android").trim(),
                '.',
            )
            .unwrap_or_default(),
            // Chrome for Android leaves both empty.
            architecture: String::new(),
            bitness: String::new(),
            model,
            mobile,
            wow64: false,
            form_factors: strings(&[if mobile { "Mobile" } else { "Tablet" }]),
        });
    }
    if let Some(windows) = tokens.iter().find(|token| token.starts_with("Windows NT")) {
        let version = match windows.trim_start_matches("Windows NT").trim() {
            "10.0" => unquote(DEFAULT_SEC_CH_UA_PLATFORM_VERSION),
            "6.3" => "0.3.0".to_owned(),
            "6.2" => "0.2.0".to_owned(),
            "6.1" => "0.1.0".to_owned(),
            _ => "0.0.0".to_owned(),
        };
        let mut platform = desktop(
            DEFAULT_NAVIGATOR_PLATFORM,
            "Windows",
            version,
            if has("ARM64") || has("aarch64") {
                ("arm", "64")
            } else if has("Win64") || has("WOW64") {
                ("x86", "64")
            } else {
                ("x86", "32")
            },
        );
        platform.wow64 = has("WOW64");
        return Some(platform);
    }
    if has("Macintosh") {
        // navigator.platform stays "MacIntel" on Apple silicon, while UA-CH
        // reports the real CPU; current Macs are arm64.
        return Some(desktop(
            "MacIntel",
            "macOS",
            MACOS_PLATFORM_VERSION.to_owned(),
            ("arm", "64"),
        ));
    }
    if let Some(cros) = tokens.iter().find(|token| token.starts_with("CrOS")) {
        let mut parts = cros.split_whitespace().skip(1);
        let cpu = parts.next().unwrap_or("x86_64");
        let version = parts.next().unwrap_or_default().to_owned();
        return Some(desktop(
            &format!("Linux {cpu}"),
            "Chrome OS",
            version,
            linux_architecture(cpu),
        ));
    }
    if let Some(linux) = tokens.iter().find(|token| token.starts_with("Linux")) {
        let cpu = linux.trim_start_matches("Linux").trim();
        let cpu = if cpu.is_empty() { "x86_64" } else { cpu };
        return Some(desktop(
            &format!("Linux {cpu}"),
            "Linux",
            LINUX_PLATFORM_VERSION.to_owned(),
            linux_architecture(cpu),
        ));
    }
    None
}

fn linux_architecture(cpu: &str) -> (&'static str, &'static str) {
    match cpu {
        "aarch64" | "arm64" => ("arm", "64"),
        cpu if cpu.starts_with("arm") => ("arm", "32"),
        "i686" | "i386" | "x86" => ("x86", "32"),
        _ => ("x86", "64"),
    }
}

/// `14_5` / `14.5.1` padded to three components, as UA-CH reports versions.
fn dotted_version(raw: &str, separator: char) -> Option<String> {
    let mut parts: Vec<&str> = raw
        .split(separator)
        .take_while(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        .collect();
    if parts.is_empty() {
        return None;
    }
    parts.resize(3, "0");
    Some(parts.join("."))
}

fn ios_version(system: &str) -> Option<String> {
    let (_, tail) = system.split_once(" OS ")?;
    dotted_version(tail.split_whitespace().next()?, '_')
}

/// `navigator.vendor` by browser engine. Chromium (and anything unrecognised)
/// keeps Moli's Chrome value; Safari and every iOS browser report Apple's;
/// Firefox reports an empty string.
pub fn user_agent_vendor(user_agent: &str) -> &'static str {
    if user_agent.contains("Firefox/") && !user_agent.contains("Chrome/") {
        ""
    } else if user_agent.contains("AppleWebKit/")
        && !user_agent.contains("Chrome/")
        && (user_agent.contains("Safari/") || user_agent.contains("Mobile/"))
    {
        APPLE_VENDOR
    } else {
        DEFAULT_NAVIGATOR_VENDOR
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BrowserIdentityProfile, DEFAULT_USER_AGENT};

    const MAC_CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36";
    const LINUX_CHROME: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36";
    const ANDROID_CHROME: &str = "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Mobile Safari/537.36";

    #[test]
    fn user_agent_table_derives_every_platform_dependent_value() {
        // (UA, navigator.platform, UA-CH platform, platformVersion, arch, bitness, model, mobile, wow64, formFactors)
        type Row = (
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            bool,
            bool,
            &'static str,
        );
        let rows: &[Row] = &[
            (
                DEFAULT_USER_AGENT,
                "Win32",
                "Windows",
                "19.0.0",
                "x86",
                "64",
                "",
                false,
                false,
                "Desktop",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
                "Win32",
                "Windows",
                "19.0.0",
                "x86",
                "64",
                "",
                false,
                true,
                "Desktop",
            ),
            (
                "Mozilla/5.0 (Windows NT 6.1) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/109.0.0.0 Safari/537.36",
                "Win32",
                "Windows",
                "0.1.0",
                "x86",
                "32",
                "",
                false,
                false,
                "Desktop",
            ),
            (
                MAC_CHROME, "MacIntel", "macOS", "15.5.0", "arm", "64", "", false, false, "Desktop",
            ),
            (
                LINUX_CHROME,
                "Linux x86_64",
                "Linux",
                "6.8.0",
                "x86",
                "64",
                "",
                false,
                false,
                "Desktop",
            ),
            (
                "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36",
                "Linux aarch64",
                "Linux",
                "6.8.0",
                "arm",
                "64",
                "",
                false,
                false,
                "Desktop",
            ),
            (
                "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36",
                "Linux x86_64",
                "Chrome OS",
                "14541.0.0",
                "x86",
                "64",
                "",
                false,
                false,
                "Desktop",
            ),
            (
                ANDROID_CHROME,
                "Linux armv81",
                "Android",
                "10.0.0",
                "",
                "",
                "",
                true,
                false,
                "Mobile",
            ),
            (
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36",
                "Linux armv81",
                "Android",
                "14.0.0",
                "",
                "",
                "Pixel 8",
                false,
                false,
                "Tablet",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
                "iPhone",
                "iOS",
                "17.5.0",
                "arm",
                "64",
                "",
                true,
                false,
                "Mobile",
            ),
        ];
        for &(ua, navigator, platform, version, arch, bitness, model, mobile, wow64, form) in rows {
            let derived = user_agent_platform(ua).unwrap_or_else(|| panic!("{ua}"));
            assert_eq!(
                (
                    derived.navigator_platform.as_str(),
                    derived.platform.as_str(),
                    derived.platform_version.as_str(),
                    derived.architecture.as_str(),
                    derived.bitness.as_str(),
                    derived.model.as_str(),
                    derived.mobile,
                    derived.wow64,
                    derived.form_factors.join(",").as_str(),
                ),
                (
                    navigator, platform, version, arch, bitness, model, mobile, wow64, form
                ),
                "{ua}"
            );
        }
        assert_eq!(user_agent_platform("CustomAgent/1.0"), None);
        assert_eq!(
            user_agent_platform("Mozilla/5.0 (Unknown OS) Chrome/1.0"),
            None
        );
        assert_eq!(
            user_agent_platform(DEFAULT_USER_AGENT),
            Some(UserAgentPlatform::windows_default())
        );
    }

    #[test]
    fn identity_for_a_user_agent_uses_the_derived_platform_everywhere() {
        for (ua, navigator, platform, mobile) in [
            (MAC_CHROME, "MacIntel", "macOS", false),
            (LINUX_CHROME, "Linux x86_64", "Linux", false),
            (ANDROID_CHROME, "Linux armv81", "Android", true),
        ] {
            let identity = BrowserIdentityProfile::default().with_user_agent(ua);
            assert_eq!(identity.navigator_platform(), navigator, "{ua}");
            assert_eq!(identity.platform(), platform, "{ua}");
            assert_eq!(identity.mobile(), mobile, "{ua}");
            assert_eq!(identity.major_version(), "156");
            assert_eq!(identity.navigator_vendor(), "Google Inc.");
            assert!(
                identity
                    .sec_ch_ua_value()
                    .unwrap()
                    .contains("\"Google Chrome\";v=\"156\"")
            );
        }
    }

    #[test]
    fn non_chromium_user_agents_get_platform_and_vendor_but_no_client_hints() {
        let firefox =
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:128.0) Gecko/20100101 Firefox/128.0";
        let safari = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15";
        for (ua, vendor) in [(firefox, ""), (safari, "Apple Computer, Inc.")] {
            let identity = BrowserIdentityProfile::default().with_user_agent(ua);
            assert_eq!(identity.navigator_platform(), "MacIntel");
            assert_eq!(identity.navigator_vendor(), vendor);
            assert!(!identity.has_user_agent_metadata());
            assert_eq!(identity.platform(), "");
            assert!(!identity.mobile());
        }
    }

    #[test]
    fn devtools_override_without_metadata_derives_like_the_launch_flag() {
        let base = BrowserIdentityProfile::default();
        let derived =
            BrowserIdentityProfile::from_devtools_override(&base, MAC_CHROME, None, None, None);
        let flag = base.with_user_agent(MAC_CHROME);
        assert_eq!(derived, flag);
        assert_eq!(derived.platform(), "macOS");

        // An explicit CDP platform still wins for navigator.platform only.
        let explicit = BrowserIdentityProfile::from_devtools_override(
            &base,
            MAC_CHROME,
            None,
            Some("Custom".to_owned()),
            None,
        );
        assert_eq!(explicit.navigator_platform(), "Custom");
        assert_eq!(explicit.platform(), "macOS");
    }
}
