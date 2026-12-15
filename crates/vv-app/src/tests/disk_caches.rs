use super::*;

#[test]
fn sizes_read_in_decimal_units() {
    assert_eq!(format_size(0), "0 KB");
    assert_eq!(format_size(12_345), "12 KB");
    assert_eq!(format_size(450_000_000), "450 MB");
    assert_eq!(format_size(6_040_000_000), "6.0 GB");
}

#[test]
fn the_total_waits_for_every_size() {
    let mut caches = DiskCaches::default();
    assert_eq!(caches.total(), None);
    caches.sizes = NAMES.iter().map(|&name| (name, 10)).collect();
    assert_eq!(caches.total(), Some(10 * NAMES.len() as u64));
}
