//! SPEC §16.3 N3, N5: what the golden records cannot see. N1, N2, N4 are in `tests/golden/kernel.txt`.

use std::thread::sleep;
use std::time::{Duration, Instant};

use mt2d::sys::*;

#[test]
fn n3_monotonic() {
    let before = monotonic();
    sleep(Duration::from_millis(20));
    let elapsed = monotonic() - before;
    assert!((0.015..=0.5).contains(&elapsed), "elapsed {elapsed}");
}

#[test]
fn n5_halt_signal() {
    assert_eq!(SIGURG, 23);
    let start = Instant::now();
    block_urgent();
    assert!(!take_urgent());
    assert!(!take_urgent());
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_millis(100), "elapsed {elapsed:?}");
}
