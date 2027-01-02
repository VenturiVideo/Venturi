use super::*;

fn assert_sdr(transfer: Transfer, encoded: [f32; 3], expected: [f32; 3]) {
    let got = transfer.to_sdr(encoded).map(|c| c * 255.0);
    assert!(
        got.iter().zip(expected).all(|(g, e)| (g - e).abs() < 0.1),
        "{transfer:?} {encoded:?}: got {got:?}, expected {expected:?}"
    );
}

#[test]
fn sdr_is_left_alone() {
    let rgb = [0.1, 0.6, 1.0];
    assert_eq!(Transfer::Sdr.to_sdr(rgb), rgb);
}

/// Expected values computed apart, in f64 with NumPy.
#[test]
fn hdr_becomes_bt709_sdr() {
    for (encoded, expected) in [
        ([0.0; 3], [0.0; 3]),
        ([0.5; 3], [143.05; 3]),
        ([0.75; 3], [226.62; 3]),
        ([1.0; 3], [255.0; 3]),
        ([0.6, 0.3, 0.2], [196.07, 72.71, 55.98]),
        ([0.2, 0.5, 0.3], [0.0, 145.73, 84.40]),
        ([0.3, 0.3, 0.7], [69.08, 85.36, 202.57]),
    ] {
        assert_sdr(Transfer::Hlg, encoded, expected);
    }
    for (encoded, expected) in [
        ([0.0; 3], [0.0; 3]),
        ([0.5; 3], [183.57; 3]),
        ([1.0; 3], [255.0; 3]),
        ([0.2, 0.5, 0.3], [0.0, 193.02, 36.47]),
        ([0.3, 0.3, 0.7], [0.0, 31.93, 250.54]),
    ] {
        assert_sdr(Transfer::Pq, encoded, expected);
    }
}

#[test]
fn brighter_hdr_never_gets_darker() {
    for transfer in [Transfer::Hlg, Transfer::Pq] {
        let greys: Vec<f32> = (0..=255)
            .map(|code| transfer.to_sdr([code as f32 / 255.0; 3])[1])
            .collect();
        assert!(greys.is_sorted(), "{transfer:?}: {greys:?}");
    }
}
