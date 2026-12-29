//! Parsing for the HTML `window.open()` features argument.

use indexmap::IndexMap;
use style::attr::parse_integer;

/// The ordered map produced by tokenizing a `window.open()` features argument.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WindowFeatures {
    values: IndexMap<String, String>,
}

impl WindowFeatures {
    /// Returns the normalized value of `name`, if the feature was present.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// Returns whether the named feature is present and parses as true.
    pub fn boolean(&self, name: &str) -> bool {
        self.get(name).is_some_and(parse_boolean_feature_value)
    }

    /// Returns whether the tokenized feature map is empty.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Iterates over normalized feature names and values in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

/// Position and viewport size requested for a newly opened window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowOpenGeometry {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FeatureSource {
    WindowOpen,
    Element,
}

/// Parsed window features consumed by the browser runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowOpenFeatures {
    geometry: WindowOpenGeometry,
    menu_bar: bool,
    status_bar: bool,
    tool_bar: bool,
    scrollbars: bool,
    resizable: bool,
    is_popup: bool,
    split: bool,
    noopener: bool,
    noreferrer: bool,
    background: bool,
    persistent: bool,
}

impl Default for WindowOpenFeatures {
    fn default() -> Self {
        Self {
            geometry: WindowOpenGeometry::default(),
            menu_bar: true,
            status_bar: true,
            tool_bar: true,
            scrollbars: true,
            resizable: true,
            is_popup: false,
            split: false,
            noopener: false,
            noreferrer: false,
            background: false,
            persistent: false,
        }
    }
}

impl WindowOpenFeatures {
    /// Parses the HTML `window.open()` features argument.
    pub fn parse(feature_string: &str) -> Self {
        Self::parse_from(feature_string, FeatureSource::WindowOpen)
    }

    /// Declarative windowfeatures accepts presentation hints only. The
    /// element's rel attribute controls the relationship with the opener.
    pub fn parse_attribute(feature_string: &str) -> Self {
        Self::parse_from(feature_string, FeatureSource::Element)
    }

    fn parse_from(feature_string: &str, source: FeatureSource) -> Self {
        let tokenized = tokenize_window_features(feature_string);
        let mut features = Self::default();
        if tokenized.is_empty() {
            return features;
        }

        let mut ui_features_were_disabled = false;
        let mut explicit_popup = None;
        for (name, value) in tokenized.iter() {
            let numeric = || parse_integer(value.chars()).unwrap_or(0);
            let enabled = || parse_boolean_feature_value(value);
            if source == FeatureSource::WindowOpen
                && !ui_features_were_disabled
                && !matches!(name, "noopener" | "noreferrer" | "attributionsrc")
            {
                ui_features_were_disabled = true;
                features.menu_bar = false;
                features.status_bar = false;
                features.tool_bar = false;
                features.scrollbars = false;
            }

            match name {
                "left" => features.geometry.x = Some(numeric()),
                "top" => features.geometry.y = Some(numeric()),
                "width" => features.geometry.width = Some(numeric()),
                "height" => features.geometry.height = Some(numeric()),
                "popup" => explicit_popup = Some(enabled()),
                "split" => features.split = enabled(),
                _ if source == FeatureSource::Element => {}
                "menubar" => features.menu_bar = enabled(),
                "toolbar" | "location" => features.tool_bar |= enabled(),
                "status" => features.status_bar = enabled(),
                "scrollbars" => features.scrollbars = enabled(),
                "resizable" => features.resizable = enabled(),
                "noopener" => features.noopener = enabled(),
                "noreferrer" => features.noreferrer = enabled(),
                "background" => features.background = true,
                "persistent" => features.persistent = true,
                _ => {}
            }
        }

        if features.noreferrer {
            features.noopener = true;
        }
        // A split request falls back to a tab unless popup is explicit.
        // Position and size hints alone still use the legacy heuristic.
        let legacy_popup = !features.tool_bar
            || !features.menu_bar
            || !features.scrollbars
            || !features.status_bar
            || !features.resizable;
        features.is_popup = explicit_popup.unwrap_or(legacy_popup && !features.split);
        features
    }

    /// Returns the requested position and viewport size.
    pub fn geometry(&self) -> WindowOpenGeometry {
        self.geometry
    }

    /// Returns whether these features request a popup browsing context.
    pub fn is_popup(&self) -> bool {
        self.is_popup
    }

    /// Whether the attribute implies target=_blank in the absence of a target.
    pub fn implies_blank_target(&self) -> bool {
        self.split || self.is_popup
    }

    /// Returns whether the parsed features suppress the opener relationship.
    pub fn suppresses_opener(&self) -> bool {
        self.noopener
    }

    /// Returns whether the navigation must omit its referrer.
    pub fn suppresses_referrer(&self) -> bool {
        self.noreferrer
    }

    /// Returns the normalized enabled features used by the popup runtime.
    pub fn enabled_feature_strings(&self) -> Vec<String> {
        let mut enabled = Vec::new();
        if let Some(x) = self.geometry.x {
            enabled.push(format!("left={x}"));
        }
        if let Some(y) = self.geometry.y {
            enabled.push(format!("top={y}"));
        }
        if let Some(width) = self.geometry.width {
            enabled.push(format!("width={width}"));
        }
        if let Some(height) = self.geometry.height {
            enabled.push(format!("height={height}"));
        }
        if !self.is_popup {
            enabled.push("menubar".to_owned());
            enabled.push("toolbar".to_owned());
            enabled.push("status".to_owned());
            enabled.push("scrollbars".to_owned());
        }
        if self.resizable {
            enabled.push("resizable".to_owned());
        }
        if self.noopener {
            enabled.push("noopener".to_owned());
        }
        if self.background {
            enabled.push("background".to_owned());
        }
        if self.persistent {
            enabled.push("persistent".to_owned());
        }
        enabled
    }
}

/// Tokenizes a `window.open()` features argument according to the HTML Standard.
pub fn tokenize_window_features(features: &str) -> WindowFeatures {
    let mut values = IndexMap::new();
    let mut input = features.chars().peekable();

    while input.peek().is_some() {
        while input.peek().is_some_and(|&c| is_feature_separator(c)) {
            input.next();
        }

        let name = normalize_feature_name(take_feature_token(&mut input));

        while let Some(&c) = input.peek() {
            if c == '=' || c == ',' || !is_feature_separator(c) {
                break;
            }
            input.next();
        }

        let value = if input.peek().is_some_and(|&c| is_feature_separator(c)) {
            while let Some(&c) = input.peek() {
                if c == ',' || !is_feature_separator(c) {
                    break;
                }
                input.next();
            }
            take_feature_token(&mut input)
        } else {
            String::new()
        };

        if !name.is_empty() {
            values.insert(name, value);
        }
    }

    WindowFeatures { values }
}

fn take_feature_token(input: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    std::iter::from_fn(|| input.next_if(|&ch| !is_feature_separator(ch)))
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

/// Parses the value of a boolean window feature according to the HTML Standard.
pub fn parse_boolean_feature_value(value: &str) -> bool {
    feature_integer_value(value) != 0
}

fn feature_integer_value(value: &str) -> i32 {
    if value.is_empty() || matches!(value, "yes" | "true") {
        return 1;
    }
    parse_integer(value.chars()).unwrap_or(0)
}

fn is_feature_separator(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000c}' | '=' | ',')
}

fn normalize_feature_name(name: String) -> String {
    match name.as_str() {
        "screenx" => "left".to_owned(),
        "screeny" => "top".to_owned(),
        "innerwidth" => "width".to_owned(),
        "innerheight" => "height".to_owned(),
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        WindowOpenFeatures, WindowOpenGeometry, parse_boolean_feature_value,
        tokenize_window_features,
    };

    #[test]
    fn tokenizes_names_values_and_ascii_case() {
        let features = tokenize_window_features(
            " NoOpEnEr = YES, popup=true,custom=value,feature-without-value ",
        );

        assert_eq!(features.get("noopener"), Some("yes"));
        assert_eq!(features.get("popup"), Some("true"));
        assert_eq!(features.get("custom"), Some("value"));
        assert_eq!(features.get("feature-without-value"), Some(""));
        assert_eq!(features.get("NoOpEnEr"), None);
    }

    #[test]
    fn normalizes_legacy_geometry_aliases() {
        let features =
            tokenize_window_features("screenX=1,screenY=2,innerWidth=3,innerHeight=4,left=5");

        assert_eq!(features.get("left"), Some("5"));
        assert_eq!(features.get("top"), Some("2"));
        assert_eq!(features.get("width"), Some("3"));
        assert_eq!(features.get("height"), Some("4"));
        assert_eq!(features.get("screenx"), None);
        assert_eq!(
            features.iter().collect::<Vec<_>>(),
            vec![("left", "5"), ("top", "2"), ("width", "3"), ("height", "4")]
        );
    }

    #[test]
    fn parses_window_geometry_as_integers() {
        let features = WindowOpenFeatures::parse(
            "screenx=yes,screeny=-5,innerwidth=true,innerheight=240,popup=yes",
        );

        assert_eq!(
            features.geometry(),
            WindowOpenGeometry {
                x: Some(0),
                y: Some(-5),
                width: Some(0),
                height: Some(240),
            }
        );
        assert_eq!(
            &features.enabled_feature_strings()[..4],
            ["left=0", "top=-5", "width=0", "height=240"],
        );
        assert!(features.is_popup());
    }

    #[test]
    fn split_requests_use_the_explicit_popup_fallback() {
        for (input, popup) in [
            ("split", false),
            ("split=no,SpLiT=YES,width=400,resizable=no", false),
            ("split,split=0", true),
            ("splitposition=left,splitsize=30", true),
            ("popup,split", true),
            ("split,popup=0", false),
            ("split,popup,location,menubar,scrollbars,status", true),
        ] {
            assert_eq!(
                WindowOpenFeatures::parse(input).is_popup(),
                popup,
                "{input}"
            );
        }
    }

    #[test]
    fn declarative_features_only_request_presentation() {
        let features = WindowOpenFeatures::parse_attribute(
            "width=400,height=300,toolbar=0,noopener,noreferrer,background,persistent",
        );
        assert!(!features.implies_blank_target());
        assert!(!features.suppresses_opener());
        assert!(!features.suppresses_referrer());
        assert_eq!(
            features.enabled_feature_strings(),
            [
                "width=400",
                "height=300",
                "menubar",
                "toolbar",
                "status",
                "scrollbars",
                "resizable"
            ]
        );
        for (text, blank, popup) in [
            ("split, popup=0", true, false),
            ("split, popup", true, true),
            ("popup", true, true),
            ("split, split=0, popup=no", false, false),
            ("splitposition=right,splitsize=40", false, false),
        ] {
            let parsed = WindowOpenFeatures::parse_attribute(text);
            assert_eq!(parsed.implies_blank_target(), blank, "{text}");
            assert_eq!(parsed.is_popup(), popup, "{text}");
        }
    }

    #[test]
    fn later_duplicate_values_replace_earlier_values() {
        let features = tokenize_window_features("noopener=1,noopener=0,noreferrer=0,noreferrer");

        assert!(!features.boolean("noopener"));
        assert!(features.boolean("noreferrer"));
        assert_eq!(features.iter().count(), 2);
    }

    #[test]
    fn duplicate_location_uses_last_value_for_popup_classification() {
        let features = WindowOpenFeatures::parse(
            "location=yes,location=no,menubar=yes,scrollbars=yes,status=yes,resizable=yes",
        );

        assert!(features.is_popup());
    }

    #[test]
    fn duplicate_popup_feature_values_use_last_value() {
        for (feature_string, expected_popup) in [
            ("popup=yes,popup=no", false),
            ("popup=no,popup=yes", true),
            (
                "location=yes,location=no,toolbar=no,menubar=yes,resizable=yes,scrollbars=yes,status=yes",
                true,
            ),
            (
                "location=no,location=yes,toolbar=no,menubar=yes,resizable=yes,scrollbars=yes,status=yes",
                false,
            ),
            (
                "toolbar=yes,toolbar=no,location=no,menubar=yes,resizable=yes,scrollbars=yes,status=yes",
                true,
            ),
            (
                "toolbar=no,toolbar=yes,location=no,menubar=yes,resizable=yes,scrollbars=yes,status=yes",
                false,
            ),
            (
                "menubar=yes,menubar=no,location=yes,resizable=yes,scrollbars=yes,status=yes",
                true,
            ),
            (
                "menubar=no,menubar=yes,location=yes,resizable=yes,scrollbars=yes,status=yes",
                false,
            ),
            (
                "resizable=yes,resizable=no,location=yes,menubar=yes,scrollbars=yes,status=yes",
                true,
            ),
            (
                "resizable=no,resizable=yes,location=yes,menubar=yes,scrollbars=yes,status=yes",
                false,
            ),
            (
                "scrollbars=yes,scrollbars=no,location=yes,menubar=yes,resizable=yes,status=yes",
                true,
            ),
            (
                "scrollbars=no,scrollbars=yes,location=yes,menubar=yes,resizable=yes,status=yes",
                false,
            ),
            (
                "status=yes,status=no,location=yes,menubar=yes,resizable=yes,scrollbars=yes",
                true,
            ),
            (
                "status=no,status=yes,location=yes,menubar=yes,resizable=yes,scrollbars=yes",
                false,
            ),
        ] {
            assert_eq!(
                WindowOpenFeatures::parse(feature_string).is_popup(),
                expected_popup,
                "{feature_string}"
            );
        }
    }

    #[test]
    fn uses_only_html_ascii_whitespace_as_separators() {
        let features =
            tokenize_window_features("left\t=1\n,top\r=2\u{000c},width =3,noopener\u{000b}=0");

        assert_eq!(features.get("left"), Some("1"));
        assert_eq!(features.get("top"), Some("2"));
        assert_eq!(features.get("width"), Some("3"));
        assert_eq!(features.get("noopener"), None);
        assert_eq!(features.get("noopener\u{000b}"), Some("0"));
    }

    #[test]
    fn parses_boolean_feature_values_with_html_integer_rules() {
        for value in ["", "yes", "true", "1", "+1", "-1", "1.5", "-1.5"] {
            assert!(parse_boolean_feature_value(value), "{value:?}");
        }
        for value in ["no", "false", "0", "+0", "-0", "0.5", "error", "+"] {
            assert!(!parse_boolean_feature_value(value), "{value:?}");
        }
    }

    #[test]
    fn empty_and_separator_only_inputs_produce_empty_maps() {
        assert!(tokenize_window_features("").is_empty());
        assert!(tokenize_window_features(" \t\n\r\u{000c}=,,").is_empty());
    }

    #[test]
    fn empty_features_match_chromium_enabled_window_features() {
        let features = WindowOpenFeatures::parse("");
        assert_eq!(
            features.enabled_feature_strings(),
            ["menubar", "toolbar", "status", "scrollbars", "resizable"]
        );
        assert!(!features.suppresses_opener());
    }

    #[test]
    fn dimensions_aliases_and_boolean_features_match_chromium_shape() {
        let features = WindowOpenFeatures::parse(
            "screenX=12, screenY=24, innerWidth=640, innerHeight=480, \
             location=yes, status=0, scrollbars=1, resizable=no, noopener",
        );
        assert_eq!(
            features.enabled_feature_strings(),
            ["left=12", "top=24", "width=640", "height=480", "noopener",]
        );
        assert!(features.suppresses_opener());
    }

    #[test]
    fn popup_override_and_loose_integers_match_chromium_shape() {
        let features = WindowOpenFeatures::parse("width=640px,popup=0,background=0,persistent=no");
        assert_eq!(
            features.enabled_feature_strings(),
            [
                "width=640",
                "menubar",
                "toolbar",
                "status",
                "scrollbars",
                "resizable",
                "background",
                "persistent",
            ]
        );
    }

    #[test]
    fn noreferrer_implies_noopener_and_last_value_wins() {
        assert!(WindowOpenFeatures::parse("noreferrer=0,noreferrer=1").suppresses_opener());
        assert!(!WindowOpenFeatures::parse("noreferrer=1,noreferrer=0").suppresses_opener());
        assert_eq!(
            WindowOpenFeatures::parse("noreferrer")
                .enabled_feature_strings()
                .last()
                .map(String::as_str),
            Some("noopener")
        );
    }
}
