//! The service-manager notification (§12.5) with a stalled receiver: what the golden records cannot see. P7–P9 and
//! the escaping of diagnostics are in `tests/golden/cli.txt`.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A directory this test has just created itself, mode 0700, removed on drop; a path already there is refused (§3.1).
struct Private(PathBuf);

impl Private {
    fn new(test: &str) -> Private {
        let path = std::env::temp_dir().join(format!("mt2d-cli-{}-{test}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Private(path)
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Started by `notify_never_waits_for_a_stalled_receiver` as a child process with `NOTIFY_SOCKET` set.
#[test]
#[ignore = "runs only as a child process"]
fn notify_child() {
    mt2d::service::notify("WATCHDOG=1");
}

/// §12.1, §12.5, SR-13: a receiver that has stopped reading must not hold up the sender (the loop holding the grab).
#[test]
fn notify_never_waits_for_a_stalled_receiver() {
    let dir = Private::new("notify");
    let path = dir.0.join("socket");
    let receiver = UnixDatagram::bind(&path).unwrap();
    // Fill the receiver's queue: fresh senders, each until its own buffer is full, until a fresh one cannot send at all.
    let mut fillers = Vec::new();
    let full = (0..10_000).any(|_| {
        let filler = UnixDatagram::unbound().unwrap();
        filler.set_nonblocking(true).unwrap();
        let mut sent = 0;
        loop {
            match filler.send_to(b"x", &path) {
                Ok(_) => sent += 1,
                Err(e) => {
                    assert_eq!(e.kind(), io::ErrorKind::WouldBlock, "{e}");
                    break;
                }
            }
        }
        fillers.push(filler);
        sent == 0
    });
    assert!(full, "the receiver's queue never filled");

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "notify_child", "--ignored", "--quiet"])
        .env("NOTIFY_SOCKET", &path)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    drop((receiver, fillers, dir));
    assert!(status.expect("notify still waiting after 5 s").success());
}
