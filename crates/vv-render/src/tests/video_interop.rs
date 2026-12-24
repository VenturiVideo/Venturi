use super::{FrameImporter, GpuYuvFrame, POOLED_PLANES};

#[test]
#[ignore = "requires a Vulkan video device"]
fn a_full_import_pool_reuses_planes_after_a_size_change() {
    let device = super::open(None).unwrap();
    let importer = FrameImporter::new(&device);
    let frame = |width| GpuYuvFrame {
        planes: Some(importer.planes(width, 64)),
        pool: importer.pool.clone(),
        matrix: vv_core::ColorMatrix::Bt709,
        full_range: false,
    };
    let batch: Vec<_> = (0..POOLED_PLANES).map(|_| frame(128)).collect();
    drop(batch);
    assert_eq!(importer.pool.lock().unwrap().len(), POOLED_PLANES);

    let smaller = frame(64);
    let y = smaller.y().clone();
    let uv = smaller.uv().clone();
    drop(smaller);
    assert_eq!(importer.pool.lock().unwrap().len(), POOLED_PLANES);

    let next = frame(64);
    assert_eq!(next.y(), &y);
    assert_eq!(next.uv(), &uv);
}
