use mt2d::settings::*;

/// Every row constant names its own row of the table.
#[test]
fn row_constants_name_their_rows() {
    let rows = [
        (POINTER_TRACKING, "pointer.tracking"),
        (POINTER_RATE_RATIO, "pointer.rate_ratio"),
        (POINTER_DPI, "pointer.dpi"),
        (POINTER_SCALE, "pointer.scale"),
        (POINTER_FLAT_FACTOR, "pointer.flat_factor"),
        (FRESH_GUARD_MS, "fresh.guard_ms"),
        (FRESH_GUARD_MM, "fresh.guard_mm"),
        (CONTACT_DOWN_SIZE, "contact.down_size"),
        (CONTACT_UP_SIZE, "contact.up_size"),
        (REJECT_PALM_SIZE, "reject.palm_size"),
        (LIFT_HOLD_SIZE, "lift.hold_size"),
        (LIFT_HOLD_PRESSURE, "lift.hold_pressure"),
        (BUTTON_FREEZE_FINGERS, "button.freeze_fingers"),
        (PAD_FLIP, "pad.flip"),
        (COAST_USE, "coast.use"),
        (COAST_TIME_CONSTANT_MS, "coast.time_constant_ms"),
        (COAST_LAUNCH_SPEED, "coast.launch_speed"),
        (COAST_END_SPEED, "coast.end_speed"),
        (COAST_PAUSE_MS, "coast.pause_ms"),
        (COAST_REST_MS, "coast.rest_ms"),
    ];
    for (row, name) in rows {
        assert_eq!(TABLE[row].0, name);
    }
}
