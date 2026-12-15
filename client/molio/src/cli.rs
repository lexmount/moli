use std::{ffi::OsStr, path::PathBuf};

use anyhow::Context as _;
use clap::{
    Parser,
    builder::{BoolishValueParser, TypedValueParser},
};
use moli_fetch::LocalFilePolicy;

const BLOCK_HOST_FILE_ACCESS: &str = "MOLI_BLOCK_HOST_FILE_ACCESS";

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

    /// Block file URLs and automation-selected host paths.
    /// Also enabled by MOLI_BLOCK_HOST_FILE_ACCESS=1.
    #[arg(long)]
    pub block_host_file_access: bool,

    /// Initial Developer Tools placement. Change it in the DevTools menu.
    #[arg(long, value_enum, default_value = "right")]
    pub devtools_dock: crate::devtools::DockSide,

    /// URL or search terms to open in the first tab.
    pub url: Option<String>,
}

impl Cli {
    pub fn local_file_policy(&self) -> anyhow::Result<LocalFilePolicy> {
        self.file_policy_with_env(std::env::var_os(BLOCK_HOST_FILE_ACCESS).as_deref())
    }

    fn file_policy_with_env(&self, value: Option<&OsStr>) -> anyhow::Result<LocalFilePolicy> {
        // As in moli, validate the environment even when the flag is present.
        let blocked = value
            .map(|value| {
                BoolishValueParser::new().parse_ref(&clap::Command::new("molio"), None, value)
            })
            .transpose()
            .with_context(|| format!("Invalid value for {BLOCK_HOST_FILE_ACCESS}"))?
            .unwrap_or(false);
        Ok(if blocked || self.block_host_file_access {
            LocalFilePolicy::BlockHostFileAccess
        } else {
            LocalFilePolicy::BrowserCompatible
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_are_allowed_unless_the_flag_or_environment_blocks_them() {
        let url = "file:///tmp/example.html";
        let defaults = Cli::try_parse_from(["molio", url]).unwrap();
        let blocked = Cli::try_parse_from(["molio", "--block-host-file-access", url]).unwrap();
        for (cli, env, expected) in [
            (&defaults, None, false),
            (&defaults, Some("off"), false),
            (&defaults, Some("1"), true),
            (&blocked, None, true),
            (&blocked, Some("0"), true),
        ] {
            assert_eq!(cli.url.as_deref(), Some(url));
            let policy = cli.file_policy_with_env(env.map(OsStr::new)).unwrap();
            assert_eq!(policy.blocks_host_file_access(), expected);
        }
        let error = blocked
            .file_policy_with_env(Some(OsStr::new("invalid")))
            .unwrap_err();
        assert!(error.to_string().contains(BLOCK_HOST_FILE_ACCESS));
    }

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
        for (name, side) in [
            ("left", DockSide::Left),
            ("bottom", DockSide::Bottom),
            ("right", DockSide::Right),
            ("undocked", DockSide::Undocked),
        ] {
            let cli = Cli::try_parse_from(["molio", "--devtools-dock", name]).unwrap();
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
