//! Uses the crate as another one would, through its public names only.

use safe_text_file::{
    DEFAULT_MAX_BYTES, Error, File, Overwrite, Text, create_new, read_bytes, replace,
    replace_private,
};
use std::fs;

fn text(contents: &str) -> Text {
    Text::decode(contents.as_bytes()).unwrap()
}

#[test]
fn paths_may_be_given_as_any_kind_of_path() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    let string = path.to_str().unwrap().to_owned();

    create_new(string.as_str(), b"one").unwrap();
    replace(&string, b"two", || Ok(())).unwrap();
    replace_private(path.as_os_str(), b"three").unwrap();
    assert_eq!(
        read_bytes(path.as_path(), DEFAULT_MAX_BYTES).unwrap(),
        b"three"
    );
    assert_eq!(File::open(&path).unwrap().text().text, "three");
    let file = File::options().max_bytes(5).open(path).unwrap();
    assert_eq!(file.text().text, "three");
}

#[test]
fn the_recorded_text_changes_only_when_saved() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "one\r\n").unwrap();
    let mut file = File::open(&path).unwrap();

    let mut edited = file.text().clone();
    edited.set_text("two\n");
    assert_eq!(file.text(), &text("one\r\n"));

    fs::write(&path, "theirs").unwrap();
    assert!(file.save(edited.clone(), Overwrite::Never).is_err());
    assert_eq!(file.text(), &text("one\r\n"));

    file.save(edited.clone(), Overwrite::Always).unwrap();
    assert_eq!(file.text(), &edited);
    assert_eq!(fs::read(&path).unwrap(), b"two\r\n");
}

#[test]
fn each_kind_of_overwrite_writes_only_what_it_allows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    let opened = || {
        fs::write(&path, "original").unwrap();
        File::open(&path).unwrap()
    };

    // Unchanged on disk. There is no revision to agree to, so any that is given is out of date.
    opened().save(text("mine"), Overwrite::Never).unwrap();
    opened().save(text("mine"), Overwrite::Always).unwrap();
    assert!(matches!(
        opened().save(text("mine"), Overwrite::Revision("old")),
        Err(Error::Changed)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"original");

    // Changed on disk.
    let mut file = opened();
    fs::write(&path, "theirs").unwrap();
    let seen = file.external_revision().unwrap().unwrap();
    for refused in [Overwrite::Never, Overwrite::Revision("another")] {
        assert!(matches!(
            file.save(text("mine"), refused),
            Err(Error::Changed)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
    }
    file.save(text("mine"), Overwrite::Revision(&seen)).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"mine");

    // The revision has been dealt with, and does not allow a second save.
    assert!(matches!(
        file.save(text("again"), Overwrite::Revision(&seen)),
        Err(Error::Changed)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"mine");
}

/// Agreeing to a revision replaces it even if the text is the one that was opened.
#[test]
fn the_opened_text_can_be_put_back_over_a_change() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();
    fs::write(&path, "theirs").unwrap();

    let seen = file.external_revision().unwrap().unwrap();
    let original = file.text().clone();
    file.save(original, Overwrite::Revision(&seen)).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert!(!file.changed().unwrap());
}

#[test]
fn sequential_saves_update_state_and_stay_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "one\r\n").unwrap();
    let mut file = File::open(&path).unwrap();

    for (typed, expected) in [
        ("one\ntwo\n", b"one\r\ntwo\r\n".as_slice()),
        ("one\ntwo\nthree\n", b"one\r\ntwo\r\nthree\r\n".as_slice()),
        ("", b"".as_slice()),
    ] {
        let mut edited = file.text().clone();
        edited.set_text(typed);
        file.save(edited.clone(), Overwrite::Never).unwrap();
        assert!(!file.changed().unwrap());
        assert_eq!(file.external_revision().unwrap(), None);
        assert_eq!(file.text(), &edited);
        assert_eq!(file.baseline(), safe_text_file::fingerprint(expected));
        assert_eq!(fs::read(&path).unwrap(), expected);
    }
}

#[test]
fn external_revision_tracks_reverts_and_identical_replacements() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();

    // Editing away and reverting in place leaves no external change, and invalidates the old token.
    fs::write(&path, "other").unwrap();
    let rev = file.external_revision().unwrap().unwrap();
    assert_eq!(
        file.external_revision().unwrap().as_deref(),
        Some(rev.as_str())
    );
    fs::write(&path, "original").unwrap();
    assert!(!file.changed().unwrap());
    assert_eq!(file.external_revision().unwrap(), None);
    assert!(matches!(
        file.save(text("mine"), Overwrite::Revision(&rev)),
        Err(Error::Changed)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"original");

    // Replacing the file with identical bytes is still a distinct revision that can be overwritten.
    replace(&path, b"original", || Ok(())).unwrap();
    let replaced = file.external_revision().unwrap().unwrap();
    assert_ne!(replaced, rev);
    file.save(text("mine"), Overwrite::Revision(&replaced))
        .unwrap();
    assert!(!file.changed().unwrap());
    assert_eq!(fs::read(&path).unwrap(), b"mine");
}

#[test]
fn binary_replacement_is_reported_as_a_change_and_can_be_overwritten_by_revision() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();

    fs::write(&path, [0xff, 0xfe, 0x00, b'a']).unwrap();
    assert!(file.changed().unwrap());
    let seen = file.external_revision().unwrap().unwrap();
    assert!(matches!(
        file.save(text("mine"), Overwrite::Never),
        Err(Error::Changed)
    ));
    file.save(text("mine"), Overwrite::Revision(&seen)).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"mine");
}

#[test]
fn replacing_a_file_with_a_folder_reports_not_file_on_check() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let file = File::open(&path).unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();

    assert!(matches!(file.changed(), Err(Error::NotFile)));
    assert!(matches!(file.external_revision(), Err(Error::NotFile)));
}
