use mt2d::curve::{Curve, Meter, k, ppm, stretch};
use mt2d::settings::*;

/// The defaults with these rows changed.
fn with(rows: &[(usize, f64)]) -> Settings {
    let mut settings = Settings::default();
    for &(row, value) in rows {
        settings.0[row] = value;
    }
    settings
}

/// The curve of `settings`' pointer.tracking.
fn curve(settings: &Settings) -> Curve {
    Curve::for_index(settings.0[POINTER_TRACKING])
}

/// Tolerance 1e-4 relative (§16.3).
fn near(got: f64, want: f64) {
    assert!((got - want).abs() <= 1e-4 * want.abs(), "got {got}, want {want}");
}

fn curve_values(index: f64, points: &[(f64, f64)]) {
    let curve = Curve::for_index(index);
    for &(x, want) in points {
        near(curve.f(x), want);
    }
}

#[test]
fn c1_derived_values() {
    let c = Curve::for_index(0.6875);
    near(c.m0, 9.774774);
    near(c.b0, -37.618048);
    near(c.m1, 2513.155388);
    near(c.b1, -26197.738023);
}

#[test]
fn c2_index_0_6875() {
    curve_values(
        0.6875,
        &[
            (0.5, 0.59624),
            (1.0, 1.44584),
            (2.0, 3.91027),
            (4.0, 11.93634),
            (8.0, 40.66766),
            (10.0, 60.12970),
            (12.0, 79.67924),
            (20.0, 155.13017),
            (40.0, 272.63250),
        ],
    );
}

#[test]
fn c3_index_1() {
    curve_values(
        1.0,
        &[
            (1.0, 2.08943),
            (4.0, 22.19075),
            (8.0, 82.57574),
            (10.0, 125.27774),
            (15.0, 233.17623),
            (20.0, 323.55816),
            (40.0, 553.14086),
        ],
    );
}

#[test]
fn c4_index_0_125() {
    curve_values(0.125, &[(1.0, 1.08051), (4.0, 6.27268), (10.0, 25.14935), (19.0, 57.97419), (40.0, 110.64196)]);
}

#[test]
fn c5_index_3() {
    curve_values(3.0, &[(1.0, 4.59842), (4.0, 64.64651), (10.0, 422.11257), (12.0, 582.45421), (40.0, 1718.78428)]);
}

#[test]
fn c6_index_1_25_interpolated() {
    curve_values(1.25, &[(1.0, 2.30703), (4.0, 25.71635), (10.0, 148.22263), (20.0, 380.97105)]);
}

#[test]
fn c7_non_decreasing_and_continuous() {
    for index in [0.125, 0.5, 1.0, 2.2, 3.0] {
        let c = Curve::for_index(index);
        let mut previous = c.f(0.0);
        for step in 1..=6000 {
            let value = c.f(f64::from(step) * 0.01);
            assert!(value >= previous, "index {index}: f falls at x = {}", f64::from(step) * 0.01);
            previous = value;
        }
        for knot in [c.t0, c.t1] {
            assert!((c.f(knot + 1e-9) - c.f(knot)).abs() < 1e-6, "index {index}: gap at {knot}");
        }
        assert!(((c.m1 * c.t1 + c.b1).sqrt() - (c.m0 * c.t1 + c.b0)).abs() < 1e-6, "index {index}");
    }
}

#[test]
fn c8_ppm_defaults() {
    let s = Settings::default();
    for (speed, want) in [
        (0.0, 3.5528),
        (10.0, 4.3039),
        (25.4, 5.4646),
        (50.0, 7.3287),
        (100.0, 11.1551),
        (125.0, 13.0874),
        (150.0, 15.0323),
        (250.0, 22.4987),
        (400.0, 27.9157),
    ] {
        near(ppm(&s, &curve(&s), speed), want);
    }
}

#[test]
fn c9_ppm_with_settings() {
    let slow = with(&[(POINTER_RATE_RATIO, 0.5)]);
    near(ppm(&slow, &curve(&slow), 125.0), 8.2805);
    let big = with(&[(POINTER_DPI, 120.0), (POINTER_SCALE, 2.0)]);
    near(ppm(&big, &curve(&big), 125.0), 32.7184);
}

#[test]
fn c10_index_out_of_range() {
    assert_eq!(Curve::for_index(0.0), Curve::for_index(0.125));
    assert_eq!(Curve::for_index(0.1), Curve::for_index(0.125));
    assert_eq!(Curve::for_index(3.5), Curve::for_index(3.0));
    assert_eq!(Curve::for_index(100.0), Curve::for_index(3.0));
}

#[test]
fn k1_flat_constant() {
    near(k(&Settings::default()), 11.68504);
    near(k(&with(&[(POINTER_FLAT_FACTOR, 2.0)])), 23.37008);
    near(k(&with(&[(POINTER_FLAT_FACTOR, 0.005)])), 0.0584252);
}

#[test]
fn k2_stretch_defaults() {
    let s = Settings::default();
    for (speed, want) in [(0.0, 0.30404), (12.5, 0.38442), (125.0, 1.12001), (400.0, 2.38901), (1250.0, 2.05207)] {
        near(stretch(&s, &curve(&s), speed), want);
    }
}

#[test]
fn k3_speed_meter() {
    let mut meter = Meter::<1>::default();
    meter.restart(0.0);
    for k in 1..=10 {
        let [speed] = meter.push(0.030, f64::from(k) * 0.008, [1.0]);
        assert!((speed - 125.0).abs() <= 1e-6, "push {k}: {speed}");
    }
}

/// Time that does not advance keeps no history: speed 0, and the next frame is measured from it alone.
#[test]
fn speed_meter_restarts_when_time_does_not_advance() {
    for back in [0.0, 0.004] {
        let mut meter = Meter::<1>::default();
        meter.restart(0.0);
        assert!((meter.push(0.030, 0.008, [1.0])[0] - 125.0).abs() <= 1e-6);
        for k in 0..1000 {
            let [speed] = meter.push(0.030, 0.008 - back, [1.0]);
            assert_eq!(speed, 0.0, "back {back}, push {k}");
        }
        let [speed] = meter.push(0.030, 0.016 - back, [1.0]);
        assert!((speed - 125.0).abs() <= 1e-6, "back {back}: {speed}");
    }
}
