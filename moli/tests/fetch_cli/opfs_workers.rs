use super::{
    FixtureServer, clean_output, fixture_runtime, subprocess::run_command_with_process_timeout,
    unique_temp_dir,
};
use anyhow::Result;
use std::{process::Command, time::Duration};

fn terminate_opfs_workers_and_exit(persistent: bool) -> Result<()> {
    let runtime = fixture_runtime()?;
    let server = runtime.block_on(FixtureServer::spawn())?;
    let profile = persistent
        .then(|| unique_temp_dir("opfs-worker-terminate"))
        .transpose()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_moli"));
    command.args([
        "fetch",
        "--log-level",
        "error",
        "--http-no-proxy",
        "*",
        "--wait-until",
        "load",
        "--timeout-ms",
        "10000",
        "--eval",
        include_str!("../fixtures/opfs-worker-terminate.js"),
        &server.url("/static"),
    ]);
    if let Some(profile) = &profile {
        command.arg("--profile-dir").arg(profile);
    }
    // Script completion alone does not catch a deadlock in partition teardown.
    // Keep an external watchdog so this regression cannot strand the runner.
    let result = run_command_with_process_timeout(command, Duration::from_secs(30));
    runtime.block_on(server.shutdown());
    if let Some(profile) = profile {
        std::fs::remove_dir_all(profile)?;
    }
    let output = result?;
    assert!(output.status.success(), "{}", clean_output(&output.stderr));
    assert_eq!(clean_output(&output.stdout), "opfs-workers-terminated\n");
    Ok(())
}

#[test]
fn terminated_opfs_workers_do_not_block_cli_exit() -> Result<()> {
    terminate_opfs_workers_and_exit(false)
}

#[test]
fn terminated_opfs_workers_do_not_block_profile_shutdown() -> Result<()> {
    terminate_opfs_workers_and_exit(true)
}
