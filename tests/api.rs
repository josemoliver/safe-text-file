//! Uses the crate as another one would, through its public names only.

use safe_text_file::{
    DEFAULT_MAX_BYTES, Error, File, LineEnding, Overwrite, Text, create_new, read_bytes, replace,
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

#[test]
fn the_copy_on_disk_comes_with_the_revision_that_overwrites_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();
    assert_eq!(file.external_copy().unwrap(), None);

    fs::write(&path, "\u{feff}theirs\r\n").unwrap();
    let copy = file.external_copy().unwrap().unwrap();
    assert_eq!(copy.text, text("\u{feff}theirs\r\n"));
    assert_eq!(
        Some(&copy.revision),
        file.external_revision().unwrap().as_ref()
    );
    // Looking does not count as reading it.
    assert_eq!(file.text(), &text("original"));
    assert!(file.changed().unwrap());

    // A copy that came after the one shown is not overwritten.
    fs::write(&path, "later").unwrap();
    assert!(matches!(
        file.save(text("mine"), Overwrite::Revision(&copy.revision)),
        Err(Error::Changed)
    ));
    let later = file.external_copy().unwrap().unwrap();
    file.save(text("mine"), Overwrite::Revision(&later.revision))
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"mine");
    assert_eq!(file.external_copy().unwrap(), None);

    fs::write(&path, [0xff, 0xfe]).unwrap();
    assert!(matches!(file.external_copy(), Err(Error::Encoding)));
    fs::remove_file(&path).unwrap();
    assert!(matches!(file.external_copy(), Err(Error::Missing)));
}

#[test]
fn saving_as_a_new_file_returns_it_opened() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    for overwrite in [Overwrite::Never, Overwrite::Always] {
        let mut file = File::save_as(&path, text("one\r\n"), overwrite).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one\r\n");
        assert_eq!(file.path(), fs::canonicalize(&path).unwrap());
        assert_eq!(file.path(), File::open(&path).unwrap().path());
        assert_eq!(file.text(), &text("one\r\n"));
        assert!(!file.is_readonly());
        assert!(!file.changed().unwrap());

        file.save(text("two"), Overwrite::Never).unwrap();
        fs::write(&path, "theirs").unwrap();
        assert!(matches!(
            file.save(text("three"), Overwrite::Never),
            Err(Error::Changed)
        ));
        fs::remove_file(&path).unwrap();
    }
    assert!(matches!(
        File::save_as(&path, text("one"), Overwrite::Revision("any")),
        Err(Error::Missing)
    ));
    assert!(!path.exists());
}

#[test]
fn saving_as_an_existing_file_replaces_only_what_was_agreed_to() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let opened = File::open(&path).unwrap();

    // Even equal contents are somebody else's file.
    for contents in ["mine", "original"] {
        assert!(matches!(
            File::save_as(&path, text(contents), Overwrite::Never),
            Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::AlreadyExists
        ));
    }
    fs::write(&path, "theirs").unwrap();
    let seen = opened.external_copy().unwrap().unwrap().revision;
    fs::write(&path, "later").unwrap();
    assert!(matches!(
        File::save_as(&path, text("mine"), Overwrite::Revision(&seen)),
        Err(Error::Changed)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"later");

    let seen = opened.external_revision().unwrap().unwrap();
    let file = File::save_as(&path, text("mine"), Overwrite::Revision(&seen)).unwrap();
    assert!(!file.changed().unwrap());
    assert!(opened.changed().unwrap());

    // What is replaced need not be text.
    fs::write(&path, [0xff, 0x00]).unwrap();
    let file = File::save_as(&path, text("mine"), Overwrite::Always).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"mine");
    assert!(!file.changed().unwrap());
}

#[test]
fn saving_as_what_cannot_be_written_changes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let path = directory.path().join("a.txt");
    for overwrite in [Overwrite::Never, Overwrite::Always] {
        let mut nul = text("one");
        nul.text.push('\0');
        assert!(matches!(
            File::save_as(&path, nul, overwrite),
            Err(Error::Nul)
        ));
        assert!(matches!(
            File::options()
                .max_bytes(2)
                .save_as(&path, text("one"), overwrite),
            Err(Error::TooLarge(2))
        ));
        assert!(File::save_as(&folder, text("one"), overwrite).is_err());
        let orphan = directory.path().join("none").join("a.txt");
        assert!(matches!(
            File::save_as(orphan, text("one"), overwrite),
            Err(Error::Io { .. })
        ));
        assert!(File::save_as("", text("one"), overwrite).is_err());
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);

    // The limit goes on applying to the file that is returned.
    let mut file = File::options()
        .max_bytes(3)
        .save_as(&path, text("one"), Overwrite::Never)
        .unwrap();
    assert!(matches!(
        file.save(text("four"), Overwrite::Never),
        Err(Error::TooLarge(3))
    ));
}

#[cfg(unix)]
#[test]
fn saving_as_a_symlink_writes_to_the_file_it_leads_to() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    let link = directory.path().join("link.txt");
    std::os::unix::fs::symlink(&path, &link).unwrap();

    // It leads nowhere yet, but is there.
    assert!(File::save_as(&link, text("one"), Overwrite::Never).is_err());
    assert!(!path.exists());

    fs::write(&path, "original").unwrap();
    assert!(File::save_as(&link, text("one"), Overwrite::Never).is_err());
    let file = File::save_as(&link, text("one"), Overwrite::Always).unwrap();
    assert_eq!(file.path(), fs::canonicalize(&path).unwrap());
    assert_eq!(fs::read(&path).unwrap(), b"one");
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
}

#[cfg(windows)]
#[test]
fn saving_as_a_name_that_windows_tidies_opens_the_file_it_made() {
    let directory = tempfile::tempdir().unwrap();
    let untidy = directory.path().join("a.txt. ");
    let file = File::save_as(untidy, text("one"), Overwrite::Never).unwrap();
    let path = directory.path().join("a.txt");
    assert_eq!(file.path(), fs::canonicalize(path).unwrap());
    assert!(!file.changed().unwrap());
}

#[test]
fn a_resumed_file_notices_what_changed_in_the_meantime() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let baseline = File::open(&path).unwrap().baseline().to_owned();

    // Unchanged, even if replaced by an identical file.
    let mut file = File::resume(&path, &baseline).unwrap();
    assert!(!file.changed().unwrap());
    file.save(text("draft"), Overwrite::Never).unwrap();
    replace(&path, b"original", || Ok(())).unwrap();
    assert!(!File::resume(&path, &baseline).unwrap().changed().unwrap());

    // Changed. What is on disk can be seen, and then overwritten.
    fs::write(&path, "theirs").unwrap();
    let mut file = File::resume(&path, &baseline).unwrap();
    assert_eq!(file.baseline(), baseline);
    assert_eq!(file.text(), &text("theirs"));
    // Not even text equal to what is there, or to what was, passes for a save.
    for contents in ["draft", "theirs", "original"] {
        assert!(matches!(
            file.save(text(contents), Overwrite::Never),
            Err(Error::Changed)
        ));
    }
    let copy = file.external_copy().unwrap().unwrap();
    assert_eq!(copy.text, text("theirs"));
    file.save(text("draft"), Overwrite::Revision(&copy.revision))
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"draft");
    assert!(!file.changed().unwrap());
    file.save(text("more"), Overwrite::Never).unwrap();

    // A damaged baseline permits nothing.
    for damaged in ["", "nonsense"] {
        assert!(File::resume(&path, damaged).unwrap().changed().unwrap());
    }
    assert!(matches!(
        File::options().max_bytes(3).resume(&path, &baseline),
        Err(Error::TooLarge(3))
    ));
    fs::remove_file(&path).unwrap();
    assert!(matches!(
        File::resume(&path, &baseline),
        Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound
    ));
}

#[test]
fn text_can_be_made_and_converted_to_any_ending() {
    assert_eq!(Text::default(), text(""));
    for ending in [LineEnding::Lf, LineEnding::CrLf, LineEnding::Cr] {
        // Empty lines too, which must not run together.
        let expected = ["one", "", "", "two", ""].join(ending.as_str());
        let made = Text::new("one\r\n\n\rtwo\n", ending);
        assert_eq!(made.encode().unwrap(), expected.as_bytes());

        let mut converted = text("\u{feff}one\r\n\n\rtwo\n");
        assert!(converted.has_mixed_endings());
        converted.set_endings(ending);
        assert!(!converted.has_mixed_endings());
        assert_eq!(converted.usual_ending(), ending);
        // The mark stays.
        assert!(converted.bom);
        converted.bom = false;
        assert_eq!(converted, made);

        assert_eq!(Text::new("one", ending), text("one"));
    }
    assert_eq!(text("one").usual_ending(), LineEnding::Lf);
    assert!(!text("one").has_mixed_endings());

    // Mended if it did not match its lines.
    let mut broken = text("one\n");
    broken.endings.clear();
    broken.set_endings(LineEnding::Lf);
    assert_eq!(broken, text("one\n"));
}
