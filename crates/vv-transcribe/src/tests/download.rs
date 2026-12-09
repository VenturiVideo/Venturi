use super::*;

#[test]
fn only_abandoned_partials_are_removed() {
    let dir = std::env::temp_dir().join(format!("vv-partials-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let italian = crate::languages::language("it").unwrap();
    let weights = italian.weights();
    let part = |n: u32| dir.join(format!("{}.1-{n}.part", italian.repo));
    let old = std::time::SystemTime::now() - Duration::from_secs(600);
    let age = |path: &Path| {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    };
    // Abandoned; still being written; old but locked by its download.
    fs::write(part(0), b"x").unwrap();
    age(&part(0));
    fs::write(part(1), b"x").unwrap();
    fs::write(part(2), b"x").unwrap();
    age(&part(2));
    let active = fs::File::open(part(2)).unwrap();
    active.lock().unwrap();
    let other = dir.join("another-model.1-0.part");
    fs::write(&other, b"x").unwrap();
    age(&other);
    let lm = dir.join(format!("{}-lm.1-0.part", italian.repo));
    fs::write(&lm, b"x").unwrap();
    age(&lm);

    remove_abandoned_partials(&dir, &weights);
    assert!(!part(0).exists());
    assert!(part(1).exists() && part(2).exists() && other.exists() && lm.exists());
    remove_abandoned_partials(&dir, &italian.lm_file().unwrap());
    assert!(!lm.exists());
    drop(active);
    fs::remove_dir_all(&dir).unwrap();
}
