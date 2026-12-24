//! The program itself: the other tests read its commands on their own threads.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;

#[test]
fn it_starts_and_lists_its_commands() {
    let out = Command::new(env!("CARGO_BIN_EXE_confluence-cli")).arg("--help").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("note-input") && text.contains("extract-effect"), "{text}");
}
