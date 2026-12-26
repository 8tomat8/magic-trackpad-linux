use std::io::{self, Write};
use std::time::Duration;

use mt2d::coast::Coast;
use mt2d::mirror::{SurfaceFrame, SurfaceTouch};
use mt2d::service::wait_until;
use mt2d::settings::Settings;
use mt2d::sys::monotonic;

/// §12.1 step 5: the wait ends at the deadline however long steps 1–4 took.
#[test]
fn wait_counts_from_a_fresh_clock_reading() {
    let next = monotonic() + 0.5;
    std::thread::sleep(Duration::from_millis(200));
    let wait = wait_until(next);
    assert!((0.0..=0.3).contains(&wait), "{wait}");
}

/// A device whose first write would block and which would take every write after it.
struct FailsOnce {
    writes: usize,
}

impl Write for FailsOnce {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writes += 1;
        if self.writes == 1 { Err(io::ErrorKind::WouldBlock.into()) } else { Ok(buf.len()) }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// §12.4: after a failed write nothing more is written, also once the fault has been taken and after a reset.
#[test]
fn nothing_is_written_after_a_fault() {
    let mut coast = Coast::new(&Settings::default(), FailsOnce { writes: 0 });
    let frame = |time, x| {
        let touches = vec![SurfaceTouch { slot: 0, life: 1, at: [x, 1000.0] }];
        SurfaceFrame { time, button: false, touches }
    };
    coast.put(&frame(1.0, 1000.0));
    assert_eq!(coast.fault().map_err(|e| e.kind()), Err(io::ErrorKind::WouldBlock));
    coast.put(&frame(1.008, 1001.0));
    coast.reset(1.016);
    coast.put(&frame(1.024, 1002.0));
    assert_eq!(coast.out.writes, 1);
    assert!(coast.fault().is_ok());
}
