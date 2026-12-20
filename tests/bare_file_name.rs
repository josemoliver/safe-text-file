//! A test of its own, so that changing the current folder cannot disturb another.

#[test]
fn a_bare_file_name_is_saved_in_the_current_folder() {
    let directory = tempfile::tempdir().unwrap();
    std::env::set_current_dir(directory.path()).unwrap();
    for contents in [&b"new"[..], b"newer"] {
        safe_text_file::replace("bare.txt", contents, || Ok(())).unwrap();
        assert_eq!(
            std::fs::read(directory.path().join("bare.txt")).unwrap(),
            contents
        );
    }
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    // Windows cannot remove the current folder.
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
