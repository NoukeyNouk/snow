mod common;
use common::{HY2, Temp};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(temp: &Temp, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_snow-client"))
        .arg("--data-dir")
        .arg(temp.data())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn stdin_import_select_list_and_remove_work_across_processes() {
    let temp = Temp::new();
    let output = run(
        &temp,
        &["profiles", "import", "--name", "CLI test"],
        &format!("{HY2}\n"),
    );
    assert!(output.status.success());
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["name"], "CLI test");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("SYNTHETIC_PASSWORD"));
    let id = summary["id"].as_str().unwrap();
    assert!(
        run(&temp, &["profiles", "select", id, "1"], "")
            .status
            .success()
    );
    let list = run(&temp, &["profiles", "list"], "");
    let list: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list[0]["selected"], true);
    let status = run(&temp, &["status"], "");
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["network"], status["daemon"]["phase"]);
    assert_eq!(status["selected_profile"], id);
    assert!(
        run(&temp, &["profiles", "remove", id, "1"], "")
            .status
            .success()
    );
    let list = run(&temp, &["profiles", "list"], "");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&list.stdout).unwrap(),
        serde_json::json!([])
    );
}

#[test]
fn rejected_input_and_argv_never_echo_secret() {
    let temp = Temp::new();
    for output in [
        run(
            &temp,
            &["profiles", "import"],
            "hysteria2://SYNTHETIC_PASSWORD@example.invalid?insecure=1",
        ),
        run(&temp, &["profiles", "import", HY2], ""),
    ] {
        assert!(!output.status.success());
        for bytes in [output.stdout, output.stderr] {
            assert!(!String::from_utf8_lossy(&bytes).contains("SYNTHETIC_PASSWORD"));
        }
    }
    assert!(!temp.data().join("profiles.json").exists());
}

#[test]
fn missing_profile_or_program_fails_before_contacting_the_daemon() {
    let temp = Temp::new();
    for (command, error) in [
        (&["connect"][..], "not_found"),
        (&["launch"][..], "invalid_input"),
        (&["launch", "--", "-f"][..], "invalid_input"),
        (&["launch", "-f", "--"][..], "invalid_input"),
        (&["launch", "--", "--foreground"][..], "invalid_input"),
        (&["launch", "--foreground", "--"][..], "invalid_input"),
    ] {
        let result = run(&temp, command, "");
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).starts_with(error));
    }
    assert!(!temp.data().join("profiles.json").exists());
}

#[test]
fn concurrent_processes_share_one_catalog() {
    let temp = Temp::new();
    let children: Vec<_> = (0..8)
        .map(|_| {
            let mut child = Command::new(env!("CARGO_BIN_EXE_snow-client"))
                .arg("--data-dir")
                .arg(temp.data())
                .args(["profiles", "import"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(HY2.as_bytes())
                .unwrap();
            child
        })
        .collect();
    for child in children {
        assert!(child.wait_with_output().unwrap().status.success());
    }
    let list = run(&temp, &["profiles", "list"], "");
    assert_eq!(
        serde_json::from_slice::<Vec<serde_json::Value>>(&list.stdout)
            .unwrap()
            .len(),
        8
    );
}

#[test]
fn restrictive_umask_does_not_publish_unreadable_state() {
    use std::os::unix::{fs::MetadataExt, process::CommandExt};
    let temp = Temp::new();
    assert!(run(&temp, &["profiles", "list"], "").status.success());
    for mask in [0o200, 0o777] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_snow-client"));
        command
            .arg("--data-dir")
            .arg(temp.data())
            .args(["profiles", "import"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: only the child process's umask changes, before exec.
        unsafe {
            command.pre_exec(move || {
                libc::umask(mask);
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(HY2.as_bytes())
            .unwrap();
        assert!(child.wait_with_output().unwrap().status.success());
        assert_eq!(
            std::fs::metadata(temp.data().join("profiles.json"))
                .unwrap()
                .mode()
                & 0o7777,
            0o600
        );
        assert!(run(&temp, &["profiles", "list"], "").status.success());
    }
    let fresh = Temp::new();
    let mut command = Command::new(env!("CARGO_BIN_EXE_snow-client"));
    command
        .arg("--data-dir")
        .arg(fresh.data().join("nested/catalog"))
        .args(["profiles", "list"]);
    unsafe {
        command.pre_exec(|| {
            libc::umask(0o777);
            Ok(())
        });
    }
    assert!(command.stdout(Stdio::null()).status().unwrap().success());
    assert_eq!(
        std::fs::metadata(fresh.data()).unwrap().mode() & 0o7777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(fresh.data().join("nested/catalog/catalog.lock"))
            .unwrap()
            .mode()
            & 0o7777,
        0o600
    );
}

#[test]
fn broken_stdout_is_distinct_from_a_failed_commit() {
    use std::os::fd::{FromRawFd, OwnedFd};
    let temp = Temp::new();
    let mut fds = [0; 2];
    // SAFETY: pipe initializes both FDs on success; each is owned once below.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    drop(read);
    let mut child = Command::new(env!("CARGO_BIN_EXE_snow-client"))
        .arg("--data-dir")
        .arg(temp.data())
        .args(["profiles", "import"])
        .stdin(Stdio::piped())
        .stdout(Stdio::from(write))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(HY2.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("output_after_commit"));
    let list = run(&temp, &["profiles", "list"], "");
    assert_eq!(
        serde_json::from_slice::<Vec<serde_json::Value>>(&list.stdout)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn empty_xdg_falls_back_to_home_and_long_fragment_can_be_overridden() {
    let temp = Temp::new();
    let output = Command::new(env!("CARGO_BIN_EXE_snow-client"))
        .args(["profiles", "list"])
        .env("HOME", &temp.0)
        .env("XDG_DATA_HOME", "")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        temp.0
            .join(".local/share/snow-client/catalog.lock")
            .exists()
    );
    let uri = format!("hy2://pw@example.invalid#{}", "a".repeat(81));
    let output = run(&temp, &["profiles", "import", "--name", "Valid"], &uri);
    assert!(output.status.success());
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let id = summary["id"].as_str().unwrap();
    assert!(
        run(&temp, &["profiles", "replace", id, "1"], &uri)
            .status
            .success()
    );
}
