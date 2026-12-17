use super::*;

#[test]
fn a_device_is_read_by_name() {
    assert_eq!(parse_device("gpu\n"), Some(Device::Gpu));
    assert_eq!(parse_device("cpu"), Some(Device::Cpu));
    assert_eq!(parse_device("tpu"), None);
}
