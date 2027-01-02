use super::*;
use crate::Session;
use vv_media::test_support::TempDir;

fn lock_files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".~lock."))
        .collect()
}

fn saved_session(path: &Path) -> Session {
    let mut session = Session::default();
    session.save_to(path).unwrap();
    session
}

fn is_already_open<T>(result: Result<T, PersistenceError>) -> bool {
    matches!(result, Err(PersistenceError::AlreadyOpen))
}

#[test]
fn a_project_opens_in_one_session_at_a_time() {
    let dir = TempDir::new("vv-session-lock-open");
    let path = dir.join("p.vvproj");
    let first = saved_session(&path);
    assert_eq!(lock_files(&dir), [".~lock.p.vvproj#"]);

    let mut second = Session::default();
    assert!(is_already_open(second.open(&path)));
    assert_eq!(second.path(), None);

    drop(first);
    assert!(!cfg!(unix) || lock_files(&dir).is_empty());
    second.open(&path).unwrap();
}

#[test]
fn saving_over_a_project_open_elsewhere_is_refused() {
    let dir = TempDir::new("vv-session-lock-save-as");
    let (a, b) = (dir.join("a.vvproj"), dir.join("b.vvproj"));
    let _first = saved_session(&a);
    let before = std::fs::read(&a).unwrap();
    let mut second = saved_session(&b);

    assert!(is_already_open(second.save_to(&a)));

    assert_eq!(second.path(), Some(b.as_path()));
    assert_eq!(std::fs::read(&a).unwrap(), before);
    assert!(is_already_open(Session::default().open(&b)));
}

#[cfg(unix)]
#[test]
fn a_session_moving_on_releases_the_project_it_leaves() {
    let dir = TempDir::new("vv-session-lock-switch");
    let (a, b) = (dir.join("a.vvproj"), dir.join("b.vvproj"));
    let mut session = saved_session(&a);

    session.save_to(&b).unwrap();
    assert_eq!(lock_files(&dir), [".~lock.b.vvproj#"]);
    session.open(&b).unwrap();
    assert!(is_already_open(Session::default().open(&b)));

    session.new_project();
    assert!(lock_files(&dir).is_empty());
}

#[test]
fn a_failed_open_keeps_the_lock_of_the_current_project() {
    let dir = TempDir::new("vv-session-lock-failed-open");
    let path = dir.join("p.vvproj");
    let mut session = saved_session(&path);

    let missing = dir.join("missing.vvproj");
    assert!(session.open(&missing).is_err());

    // Outside Unix the lock file of the failed open stays, unlocked.
    assert!(!cfg!(unix) || lock_files(&dir) == [".~lock.p.vvproj#"]);
    Session::default().save_to(&missing).unwrap();
    assert!(is_already_open(Session::default().open(&path)));
}

#[test]
fn a_lock_file_left_by_a_crash_does_not_block_the_project() {
    let dir = TempDir::new("vv-session-lock-stale");
    let path = dir.join("p.vvproj");
    drop(saved_session(&path));
    std::fs::write(dir.join(".~lock.p.vvproj#"), "1\n").unwrap();

    Session::default().open(&path).unwrap();
}

#[test]
fn replacing_the_project_file_does_not_release_it() {
    let dir = TempDir::new("vv-session-lock-replaced");
    let path = dir.join("p.vvproj");
    let _session = saved_session(&path);
    let copy = dir.join("copy");
    std::fs::copy(&path, &copy).unwrap();
    std::fs::rename(&copy, &path).unwrap();

    assert!(is_already_open(Session::default().open(&path)));
}

#[cfg(unix)]
#[test]
fn a_symlink_leads_to_the_same_lock() {
    let dir = TempDir::new("vv-session-lock-symlink");
    let path = dir.join("p.vvproj");
    let _session = saved_session(&path);
    let link = dir.join("link.vvproj");
    std::os::unix::fs::symlink(&path, &link).unwrap();

    assert!(is_already_open(Session::default().open(&link)));
}

#[cfg(unix)]
#[test]
fn a_project_in_a_read_only_folder_still_opens() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("vv-session-lock-read-only");
    let path = dir.join("p.vvproj");
    drop(saved_session(&path));
    let set_mode = |mode| {
        std::fs::set_permissions(&*dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o555);
    let opened = Session::default().open(&path);
    set_mode(0o755);
    opened.unwrap();
}

#[cfg(unix)]
#[test]
fn a_symlink_to_a_file_not_there_yet_locks_that_file() {
    let dir = TempDir::new("vv-session-lock-dangling");
    let path = dir.join("p.vvproj");
    let link = dir.join("link.vvproj");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    let _session = saved_session(&link);

    assert!(is_already_open(Session::default().open(&path)));
}

#[cfg(unix)]
#[test]
fn a_symlink_in_place_of_the_lock_file_does_not_harm_its_target() {
    let dir = TempDir::new("vv-session-lock-planted");
    let path = dir.join("p.vvproj");
    drop(saved_session(&path));
    let other = dir.join("other");
    std::fs::write(&other, "precious").unwrap();
    std::os::unix::fs::symlink(&other, dir.join(".~lock.p.vvproj#")).unwrap();

    let mut session = Session::default();
    session.open(&path).unwrap();
    drop(session);

    assert_eq!(std::fs::read_to_string(&other).unwrap(), "precious");
}

#[test]
fn a_file_with_content_in_place_of_the_lock_file_is_not_removed() {
    let dir = TempDir::new("vv-session-lock-not-ours");
    let path = dir.join("p.vvproj");
    drop(saved_session(&path));
    let taken = dir.join(".~lock.p.vvproj#");
    std::fs::write(&taken, "precious").unwrap();

    drop(saved_session(&path));

    assert_eq!(std::fs::read_to_string(&taken).unwrap(), "precious");
}

#[cfg(unix)]
#[test]
fn a_file_that_replaced_the_lock_file_is_not_removed() {
    let dir = TempDir::new("vv-session-lock-swapped");
    let path = dir.join("p.vvproj");
    let session = saved_session(&path);
    let other = dir.join("other");
    std::fs::write(&other, "").unwrap();
    std::fs::rename(&other, dir.join(".~lock.p.vvproj#")).unwrap();

    drop(session);

    assert_eq!(lock_files(&dir), [".~lock.p.vvproj#"]);
}

#[test]
fn a_save_finishing_after_a_project_switch_keeps_the_new_project() {
    let dir = TempDir::new("vv-session-lock-late-save");
    let (a, b) = (dir.join("a.vvproj"), dir.join("b.vvproj"));
    drop(saved_session(&b));
    let mut session = saved_session(&a);
    let pending = session.begin_save(&a).unwrap();

    session.open(&b).unwrap();
    session.finish_save(pending);

    assert_eq!(session.path(), Some(b.as_path()));
    assert!(is_already_open(Session::default().open(&b)));
    Session::default().open(&a).unwrap();
}

#[test]
fn a_save_finishing_after_a_save_as_keeps_the_new_file() {
    let dir = TempDir::new("vv-session-lock-late-save-as");
    let (a, b) = (dir.join("a.vvproj"), dir.join("b.vvproj"));
    let mut session = saved_session(&a);
    let pending = session.begin_save(&a).unwrap();

    session.save_to(&b).unwrap();
    session.finish_save(pending);

    assert_eq!(session.path(), Some(b.as_path()));
    assert!(is_already_open(Session::default().open(&b)));
    Session::default().open(&a).unwrap();
}

#[cfg(unix)]
#[test]
fn a_late_save_over_a_newer_one_through_a_symlink_leaves_it_unsaved() {
    let dir = TempDir::new("vv-session-lock-late-alias");
    late_save_through_a_symlink(&dir, false);
}

#[cfg(unix)]
#[test]
fn a_late_save_over_a_newer_one_leaves_it_unsaved_without_a_lock_too() {
    let dir = TempDir::new("vv-session-lock-late-alias-unlocked");
    // A folder in place of the lock file: it cannot be opened.
    std::fs::create_dir(dir.join(".~lock.p.vvproj#")).unwrap();
    late_save_through_a_symlink(&dir, false);
    std::fs::remove_file(dir.join("link.vvproj")).unwrap();
    late_save_through_a_symlink(&dir, true);
}

#[cfg(unix)]
#[test]
fn a_late_save_over_a_newer_one_leaves_it_unsaved_with_its_symlink_gone() {
    let dir = TempDir::new("vv-session-lock-late-alias-gone");
    late_save_through_a_symlink(&dir, true);
}

#[cfg(unix)]
fn late_save_through_a_symlink(dir: &Path, link_removed: bool) {
    let (path, link) = (dir.join("p.vvproj"), dir.join("link.vvproj"));
    let mut session = saved_session(&path);
    std::os::unix::fs::symlink(&path, &link).unwrap();
    let pending = session.begin_save(&path).unwrap();

    session.create_timeline(vv_core::Timeline {
        name: "Newer".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (64, 48),
        tracks: Vec::new(),
        markers: Vec::new(),
        master: Default::default(),
    });
    session.save_to(&link).unwrap();
    if link_removed {
        std::fs::remove_file(&link).unwrap();
    }
    session.finish_save(pending);

    assert!(session.has_unsaved_changes());
    assert_eq!(session.path(), Some(link.as_path()));
}
