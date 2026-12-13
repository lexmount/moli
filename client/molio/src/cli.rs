use std::path::PathBuf;

use clap::Parser;

/// Open the molio desktop browser.
#[derive(Parser)]
#[command(
    version,
    after_help = "Press F12 to open Developer Tools for the selected tab."
)]
pub struct Cli {
    /// Persist the browser profile in this directory.
    #[arg(long, value_name = "DIRECTORY")]
    pub profile_dir: Option<PathBuf>,

    /// Limit the frame rate (0 for unlimited). Omit to follow the display refresh rate.
    #[arg(long, value_name = "HZ")]
    pub max_fps: Option<u32>,

    /// Expose CDP on 127.0.0.1 (0 chooses a free port).
    #[arg(long, value_name = "PORT")]
    pub remote_debugging_port: Option<u16>,

    /// Initial Developer Tools placement. Change it in the DevTools menu.
    #[arg(long, value_enum, default_value = "right")]
    pub devtools_dock: crate::devtools::DockSide,

    /// URL or search terms to open in the first tab.
    pub url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omitted_limits_and_ports_are_distinct_from_zero() {
        let defaults = Cli::try_parse_from(["molio"]).unwrap();
        assert_eq!(defaults.max_fps, None);
        assert_eq!(defaults.remote_debugging_port, None);
        assert_eq!(defaults.url, None);

        let cli = Cli::try_parse_from([
            "molio",
            "--profile-dir",
            "my profile",
            "example.org",
            "--max-fps",
            "0",
            "--remote-debugging-port=0",
        ])
        .unwrap();
        assert_eq!(cli.profile_dir, Some(PathBuf::from("my profile")));
        assert_eq!(cli.url.as_deref(), Some("example.org"));
        assert_eq!(cli.max_fps, Some(0));
        assert_eq!(cli.remote_debugging_port, Some(0));
    }

    #[test]
    fn devtools_placement_is_independent_of_remote_debugging() {
        use crate::devtools::DockSide;
        let default = Cli::try_parse_from(["molio"]).unwrap();
        assert_eq!(default.devtools_dock, DockSide::Right);
        for side in [
            DockSide::Left,
            DockSide::Bottom,
            DockSide::Right,
            DockSide::Undocked,
        ] {
            let name = serde_json::to_value(side).unwrap();
            let cli =
                Cli::try_parse_from(["molio", "--devtools-dock", name.as_str().unwrap()]).unwrap();
            assert_eq!(cli.devtools_dock, side);
            assert_eq!(cli.remote_debugging_port, None);
        }
        assert!(Cli::try_parse_from(["molio", "--devtools-dock=top"]).is_err());
    }

    #[test]
    fn rejects_invalid_options_instead_of_opening_them_as_addresses() {
        assert!(Cli::try_parse_from(["molio", "--unknown"]).is_err());
        assert!(Cli::try_parse_from(["molio", "--remote-debugging-port", "65536"]).is_err());
        assert!(Cli::try_parse_from(["molio", "--max-fps=-1"]).is_err());
    }
}
