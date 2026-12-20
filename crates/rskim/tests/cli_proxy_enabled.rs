#![cfg(feature = "proxy")]

//! Verify that an opt-in build exposes the proxy without a server start.

use predicates::prelude::*;

mod common;

fn skim_cmd() -> assert_cmd::Command {
    let mut cmd = common::skim();
    cmd.env_remove("SKIM_PASSTHROUGH").env_remove("SKIM_DEBUG");
    cmd
}

#[test]
fn proxy_help_describes_the_reverse_proxy() {
    skim_cmd()
        .args(["proxy", "--help"])
        .assert()
        .success()
        .stderr(predicate::str::contains("HTTP reverse proxy"));
}

#[test]
fn all_five_completions_list_proxy() {
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        skim_cmd()
            .args(["completions", shell])
            .assert()
            .success()
            .stdout(predicate::str::contains("proxy"));
    }
}
