use super::*;

/// Lets the next report through without waiting.
fn elapse(meter: &mut Meter) {
    let (at, _) = meter.last.as_mut().unwrap();
    *at = at.checked_sub(REPORT_INTERVAL).unwrap();
}

#[test]
fn reports_add_up_over_the_stages_and_always_increase() {
    let (progress, mut reports) = Progress::channel();
    let mut meter = Meter::new(progress, 30.0);
    let mut done = Vec::new();
    for (finished, secs) in [(0.0, 0.0), (0.0, 0.0), (0.0, 4.0), (10.0, 5.0), (0.0, 99.0)] {
        meter.finish_stage(finished);
        let _ = meter.report(secs, || "Working".into());
        elapse(&mut meter);
        let report = reports.try_recv().unwrap();
        assert_eq!(report.total, 30.0);
        done.push(report.done);
    }
    assert_eq!(done, [0.0, MIN_STEP, 4.0, 15.0, 30.0]);
}

#[test]
fn close_reports_are_dropped() {
    let (progress, mut reports) = Progress::channel();
    let mut meter = Meter::new(progress, 10.0);
    let _ = meter.report(1.0, || "first".into());
    let _ = meter.report(2.0, || unreachable!());
    assert_eq!(reports.try_recv().unwrap().message, "first");
    assert!(reports.try_recv().is_err());
}
