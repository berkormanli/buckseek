//! End-to-end tests for the `buckseek` CLI binary.

use std::fs;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_buckseek"))
}

#[test]
fn test_cli_full_lifecycle_and_errors() {
    let dir = std::env::temp_dir().join(format!(
        "buckseek-cli-e2e-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let uri = format!("file://{}/idx", dir.display());
    let input = dir.join("docs.jsonl");
    fs::write(
        &input,
        concat!(
            r#"{"id":"c1","text":"buckseek hybrid range search","vector":[1,0,0,0],"metadata":{"k":"v"}}"#,
            "\n",
            r#"{"id":"c2","text":"second document to delete","vector":[0,1,0,0],"metadata":{"k":"other"}}"#,
            "\n"
        ),
    )
    .unwrap();

    // --help
    let help = bin().arg("--help").output().unwrap();
    assert!(help.status.success());

    // invalid subcommand fails non-zero
    let bad = bin().arg("bogus").output().unwrap();
    assert!(!bad.status.success());

    // missing required flags fails non-zero
    let missing = bin().args(["init", "--bucket", &uri]).output().unwrap();
    assert!(!missing.status.success());

    // init
    let init = bin()
        .args(["init", "--bucket", &uri, "--dimensions", "4", "--metric", "cosine", "--quantization", "sq8"])
        .output()
        .unwrap();
    assert!(init.status.success(), "init stderr: {}", String::from_utf8_lossy(&init.stderr));

    // upsert
    let up = bin()
        .args(["upsert", "--bucket", &uri, "--input", input.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(up.status.success(), "upsert stderr: {}", String::from_utf8_lossy(&up.stderr));

    // search --json
    let search_json = bin()
        .args([
            "search", "--bucket", &uri, "--text", "hybrid range",
            "--vector", "[1,0,0,0]", "--filter", r#"{"k":"v"}"#, "--top-k", "5", "--json",
        ])
        .output()
        .unwrap();
    assert!(search_json.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&search_json.stdout).unwrap();
    assert_eq!(parsed["hits"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["hits"][0]["id"], "c1");

    // search formatted table
    let search_tbl = bin()
        .args(["search", "--bucket", &uri, "--text", "hybrid"])
        .output()
        .unwrap();
    assert!(search_tbl.status.success());
    assert!(String::from_utf8_lossy(&search_tbl.stdout).contains("c1"));

    // inspect
    let insp = bin().args(["inspect", "--bucket", &uri]).output().unwrap();
    assert!(insp.status.success());
    let insp_val: serde_json::Value = serde_json::from_slice(&insp.stdout).unwrap();
    assert_eq!(insp_val["manifest"]["total_docs"], 2);

    // delete
    let del = bin().args(["delete", "--bucket", &uri, "--ids", "c2"]).output().unwrap();
    assert!(del.status.success());

    // compact
    let comp = bin().args(["compact", "--bucket", &uri]).output().unwrap();
    assert!(comp.status.success());
    let comp_val: serde_json::Value = serde_json::from_slice(&comp.stdout).unwrap();
    assert_eq!(comp_val["totalDocs"], 1);
    assert_eq!(comp_val["reclaimedDocs"], 1);

    // bench smoke run
    let bench = bin()
        .args(["bench", "--docs", "100", "--dims", "16", "--queries", "5"])
        .output()
        .unwrap();
    assert!(bench.status.success(), "bench stderr: {}", String::from_utf8_lossy(&bench.stderr));
    let bench_val: serde_json::Value = serde_json::from_slice(&bench.stdout).unwrap();
    assert_eq!(bench_val["docs"], 100);

    let _ = fs::remove_dir_all(&dir);
}
