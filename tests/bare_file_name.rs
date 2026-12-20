//! A test of its own, so that changing the current folder cannot disturb another.

#[test]
fn a_bare_file_name_is_saved_in_the_current_folder() {
    let directory = tempfile::tempdir().unwrap();
    std::env::set_current_dir(directory.path()).unwrap();

    safe_text_file::create_new("created.txt", b"first").unwrap();
    assert_eq!(
        std::fs::read(directory.path().join("created.txt")).unwrap(),
        b"first"
    );

    safe_text_file::replace_private("private.txt", b"secret").unwrap();
    assert_eq!(
        std::fs::read(directory.path().join("private.txt")).unwrap(),
        b"secret"
    );

    for contents in [&b"new"[..], b"newer"] {
        safe_text_file::replace("bare.txt", contents, || Ok(())).unwrap();
        assert_eq!(
            std::fs::read(directory.path().join("bare.txt")).unwrap(),
            contents
        );
    }

    let mut file = safe_text_file::File::open("bare.txt").unwrap();
    assert_eq!(
        file.path(),
        std::fs::canonicalize(directory.path().join("bare.txt")).unwrap()
    );
    file.save(
        safe_text_file::Text::decode(b"saved").unwrap(),
        safe_text_file::Overwrite::Never,
    )
    .unwrap();
    assert_eq!(
        std::fs::read(directory.path().join("bare.txt")).unwrap(),
        b"saved"
    );

    let file = safe_text_file::File::save_as(
        "as.txt",
        safe_text_file::Text::decode(b"one").unwrap(),
        safe_text_file::Overwrite::Never,
    )
    .unwrap();
    assert_eq!(
        file.path(),
        std::fs::canonicalize(directory.path().join("as.txt")).unwrap()
    );

    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 4);
    // Windows cannot remove the current folder.
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
