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
    assert_eq!(status["network"], "not_implemented");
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
fn network_commands_are_not_simulated() {
    let temp = Temp::new();
    for command in ["connect", "disconnect", "launch"] {
        assert!(!run(&temp, &[command], "").status.success());
    }
    assert!(!temp.data().exists());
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
