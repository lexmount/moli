//! Launch-time timezone, locale and geolocation defaults.
//!
//! These are process-wide, like the ICU defaults they feed: every Page and
//! Worker observes them, a CDP Emulation override wins while it is claimed,
//! and releasing that claim returns to these values rather than to the host.

use std::fmt;

use moli_core::protocol_types::{GeolocationPositionOverride, set_launch_geolocation};
use moli_system_locale::{ConfiguredLocale, parse_configured_locale};

use crate::cli::CommonArgs;

/// Accepted ranges, kept in one place so messages and checks cannot drift.
struct Limits;

impl Limits {
    const LATITUDE: f64 = 90.0;
    const LONGITUDE: f64 = 180.0;
    const GEOLOCATION_FIELDS: &'static str = "LAT,LON[,ACCURACY]";
    /// Playwright and Puppeteer use 0 when a caller omits accuracy.
    const DEFAULT_ACCURACY_METERS: f64 = 0.0;
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LaunchEnvironment {
    pub timezone: Option<String>,
    pub locale: Option<ConfiguredLocale>,
    pub geolocation: Option<GeolocationPositionOverride>,
}

/// Machine-readable code, human message, offending value and accepted range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchEnvironmentError {
    pub code: &'static str,
    pub message: &'static str,
    pub actual: String,
    pub limit: String,
}

impl fmt::Display for LaunchEnvironmentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}: {} (got `{}`, expected {})",
            self.code, self.message, self.actual, self.limit
        )
    }
}

impl std::error::Error for LaunchEnvironmentError {}

impl LaunchEnvironment {
    pub fn from_common_args(common: &CommonArgs) -> Result<Self, LaunchEnvironmentError> {
        Ok(Self {
            timezone: common.timezone.as_deref().map(parse_timezone).transpose()?,
            locale: common.locale.as_deref().map(parse_locale).transpose()?,
            geolocation: common
                .geolocation
                .as_deref()
                .map(parse_geolocation)
                .transpose()?,
        })
    }

    /// Installs the defaults for this process; `None` fields restore the host
    /// values. Must run before the browser creates Pages or Workers.
    pub fn install(&self) -> Result<(), LaunchEnvironmentError> {
        moli_core::set_process_environment_defaults(
            self.locale.as_ref().map(|locale| locale.tag.as_str()),
            self.timezone.as_deref(),
        )
        .map_err(|error| match error {
            moli_core::ProcessEnvironmentError::InvalidTimezone => LaunchEnvironmentError {
                code: "invalid_timezone",
                message: "--timezone is not a time zone known to ICU",
                actual: self.timezone.clone().unwrap_or_default(),
                limit: "an IANA time zone id such as `Asia/Hong_Kong`".to_owned(),
            },
            moli_core::ProcessEnvironmentError::InvalidLocale => LaunchEnvironmentError {
                code: "invalid_locale",
                message: "--locale was rejected by ICU",
                actual: self
                    .locale
                    .as_ref()
                    .map(|locale| locale.tag.clone())
                    .unwrap_or_default(),
                limit: "a BCP 47 language tag such as `zh-HK`".to_owned(),
            },
            other => LaunchEnvironmentError {
                code: "environment_defaults_unavailable",
                message: "launch defaults could not be installed",
                actual: other.to_string(),
                limit: "no active Emulation override at launch".to_owned(),
            },
        })?;
        set_launch_geolocation(self.geolocation.clone());
        Ok(())
    }
}

/// Syntax only; whether ICU knows the zone is checked by `install`, which is
/// the authority (the zone database is ICU's, not ours).
fn parse_timezone(value: &str) -> Result<String, LaunchEnvironmentError> {
    if value.is_empty()
        || value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(LaunchEnvironmentError {
            code: "invalid_timezone",
            message: "--timezone must be a non-empty id without whitespace",
            actual: value.to_owned(),
            limit: "an IANA time zone id such as `Asia/Hong_Kong`".to_owned(),
        });
    }
    Ok(value.to_owned())
}

fn parse_locale(value: &str) -> Result<ConfiguredLocale, LaunchEnvironmentError> {
    parse_configured_locale(value).ok_or_else(|| LaunchEnvironmentError {
        code: "invalid_locale",
        message: "--locale is not a well-formed BCP 47 language tag",
        actual: value.to_owned(),
        limit: "a BCP 47 language tag such as `zh-HK` (not `zh_HK.UTF-8`)".to_owned(),
    })
}

fn parse_geolocation(value: &str) -> Result<GeolocationPositionOverride, LaunchEnvironmentError> {
    let error = |code, message, limit: String| LaunchEnvironmentError {
        code,
        message,
        actual: value.to_owned(),
        limit,
    };
    let fields: Vec<&str> = value.split(',').map(str::trim).collect();
    if !(2..=3).contains(&fields.len()) {
        return Err(error(
            "invalid_geolocation",
            "--geolocation needs two or three comma-separated numbers",
            Limits::GEOLOCATION_FIELDS.to_owned(),
        ));
    }
    let number = |field: &str| field.parse::<f64>().ok().filter(|value| value.is_finite());
    let (Some(latitude), Some(longitude)) = (number(fields[0]), number(fields[1])) else {
        return Err(error(
            "invalid_geolocation",
            "--geolocation latitude and longitude must be finite numbers",
            Limits::GEOLOCATION_FIELDS.to_owned(),
        ));
    };
    if latitude.abs() > Limits::LATITUDE {
        return Err(error(
            "latitude_out_of_range",
            "--geolocation latitude is out of range",
            format!("-{0} to {0}", Limits::LATITUDE),
        ));
    }
    if longitude.abs() > Limits::LONGITUDE {
        return Err(error(
            "longitude_out_of_range",
            "--geolocation longitude is out of range",
            format!("-{0} to {0}", Limits::LONGITUDE),
        ));
    }
    let accuracy = match fields.get(2) {
        None => Limits::DEFAULT_ACCURACY_METERS,
        Some(field) => number(field).filter(|value| *value >= 0.0).ok_or_else(|| {
            error(
                "accuracy_out_of_range",
                "--geolocation accuracy must be a non-negative number of meters",
                ">= 0".to_owned(),
            )
        })?,
    };
    Ok(GeolocationPositionOverride {
        latitude,
        longitude,
        accuracy,
        altitude: None,
        altitude_accuracy: None,
        heading: None,
        speed: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geolocation_accepts_two_or_three_numbers_and_rejects_out_of_range_values() {
        let position = parse_geolocation("22.3, 114.2").unwrap();
        assert_eq!(
            (position.latitude, position.longitude, position.accuracy),
            (22.3, 114.2, 0.0)
        );
        let position = parse_geolocation("-33.86,151.2,25").unwrap();
        assert_eq!(
            (position.latitude, position.longitude, position.accuracy),
            (-33.86, 151.2, 25.0)
        );
        for (value, code) in [
            ("22.3", "invalid_geolocation"),
            ("22.3,114.2,1,2", "invalid_geolocation"),
            ("north,114.2", "invalid_geolocation"),
            ("NaN,114.2", "invalid_geolocation"),
            ("inf,114.2", "invalid_geolocation"),
            ("90.0001,0", "latitude_out_of_range"),
            ("-91,0", "latitude_out_of_range"),
            ("0,180.5", "longitude_out_of_range"),
            ("0,0,-1", "accuracy_out_of_range"),
            ("0,0,x", "accuracy_out_of_range"),
        ] {
            let error = parse_geolocation(value).unwrap_err();
            assert_eq!(error.code, code, "{value}");
            assert_eq!(error.actual, value);
            assert!(!error.limit.is_empty());
        }
    }

    #[test]
    fn timezone_syntax_and_locale_errors_carry_code_value_and_limit() {
        assert_eq!(parse_timezone("Asia/Hong_Kong").unwrap(), "Asia/Hong_Kong");
        for value in ["", "Asia/Hong Kong", "UTC\n"] {
            assert_eq!(parse_timezone(value).unwrap_err().code, "invalid_timezone");
        }
        let error = parse_locale("zh_HK.UTF-8").unwrap_err();
        assert_eq!(error.code, "invalid_locale");
        assert_eq!(
            error.to_string(),
            "invalid_locale: --locale is not a well-formed BCP 47 language tag \
             (got `zh_HK.UTF-8`, expected a BCP 47 language tag such as `zh-HK` (not `zh_HK.UTF-8`))"
        );
    }

    #[test]
    fn unknown_zone_is_refused_at_install_without_changing_the_defaults() {
        let environment = LaunchEnvironment {
            timezone: Some("Mars/Olympus".to_owned()),
            ..Default::default()
        };
        let error = environment.install().unwrap_err();
        assert_eq!(error.code, "invalid_timezone");
        assert_eq!(error.actual, "Mars/Olympus");
        assert_eq!(moli_core::protocol_types::launch_geolocation(), None);
    }
}
