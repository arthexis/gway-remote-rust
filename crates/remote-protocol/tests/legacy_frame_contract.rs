use remote_protocol::LEGACY_MAX_REQUEST_BYTES;

#[test]
fn publishes_the_legacy_linux_receiver_frame_limit() {
    // Python baseline 0731157 accepts a padded frame of 64 KiB and rejects one extra byte.
    // tests/legacy_inventory_test.py exercises both cases on the legacy receiver.
    assert_eq!(LEGACY_MAX_REQUEST_BYTES, 64 * 1024);
}
