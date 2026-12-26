//! Key sender, SPEC §16.3 H1–H3: `dist/mt2d-keys` read into a shell in which no signal can be sent.

use std::fs::{self, DirBuilder};
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/dist/mt2d-keys");
/// The largest pid the kernel allows is one less: no process has this number.
const TARGET: &str = "4194304";
const HALT: &str = "-URG 4194304\n";
/// H1's input: eleven lines.
const LAYERS: &str = "/main\n+control\n+meta\n-meta\n-control\n+shift\n-shift\ncontrol\n +control\n\n+\n";

/// A directory this test has just created itself, mode 0700, removed on drop; a path already there is refused (§3.1).
struct Private(PathBuf);

impl Private {
    fn new(test: &str) -> Private {
        let path = std::env::temp_dir().join(format!("mt2d-keys-{}-{test}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Private(path)
    }

    /// A file in the directory holding `text`.
    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The script, given `file` as its one argument (or none) and `input` on standard input, in `bash -p` with an empty
/// environment, the builtin `kill` switched off, a function `kill` that prints its arguments, and no directory in `PATH`.
fn sender(file: Option<&Path>, input: &str) -> Output {
    let shell = r#"enable -n kill; kill() { printf '%s\n' "$*"; }; script=$1; shift; PATH=/nonexistent; . "$script" "$@""#;
    let mut child = Command::new("/bin/bash")
        .args(["-p", "-c", shell, "bash", SCRIPT])
        .args(file)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn h1_every_layer_change_halts_the_number_in_the_file() {
    let dir = Private::new("h1");
    let out = sender(Some(&dir.file("procs", &format!("{TARGET}\n"))), LAYERS);
    assert_eq!(text(&out.stdout), HALT.repeat(7));
    assert_eq!(text(&out.stderr), "");
}

#[test]
fn h2_no_usable_number_sends_nothing() {
    let dir = Private::new("h2");
    let files = [
        ("(a) does not exist", Some(dir.0.join("absent"))),
        ("(b) empty", Some(dir.file("empty", ""))),
        ("(c) Linux", Some(dir.file("word", "Linux\n"))),
        ("(d) 0", Some(dir.file("zero", "0\n"))),
        ("(e) -1", Some(dir.file("minus", "-1\n"))),
        ("(f) no argument", None),
    ];
    for (case, file) in &files {
        let out = sender(file.as_deref(), LAYERS);
        assert_eq!(text(&out.stdout), "", "{case}: nothing is printed");
        assert_eq!(text(&out.stderr), "", "{case}: nothing is printed");
    }
}

#[test]
fn h3_only_the_first_line_of_the_file_counts() {
    let dir = Private::new("h3");
    let out = sender(Some(&dir.file("procs", &format!("{TARGET}\n77\n"))), "+control\n");
    assert_eq!(text(&out.stdout), HALT);
    assert_eq!(text(&out.stderr), "");
}
