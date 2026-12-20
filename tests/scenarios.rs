//! Less usual files and situations, through the public names only.

use safe_text_file::{
    Error, File, LineEnding, Overwrite, Text, create_new, fingerprint, read_bytes, replace,
};
use std::{fs, io::ErrorKind, path::Path};

const BOM: &str = "\u{feff}";

fn text(contents: &str) -> Text {
    Text::decode(contents.as_bytes()).unwrap()
}

fn count(folder: &Path) -> usize {
    fs::read_dir(folder).unwrap().count()
}

/// Every string of at most `length` of these characters.
fn strings(length: usize) -> Vec<String> {
    let mut all = vec![String::new()];
    let mut last = all.clone();
    for _ in 0..length {
        last = last
            .iter()
            .flat_map(|start| ['a', 'é', '\r', '\n'].map(|next| format!("{start}{next}")))
            .collect();
        all.extend_from_slice(&last);
    }
    all
}

#[test]
fn every_short_file_is_written_back_byte_for_byte() {
    for contents in strings(6) {
        for bytes in [contents.clone(), format!("{BOM}{contents}")] {
            let decoded = text(&bytes);
            assert!(!decoded.text.contains('\r'), "{bytes:?}");
            assert_eq!(decoded.encode().unwrap(), bytes.as_bytes(), "{bytes:?}");
        }
    }
}

#[test]
fn every_short_edit_can_be_written() {
    let all = strings(4);
    let lines = |s: &str| s.replace("\r\n", "\n").replace('\r', "\n");
    for from in &all {
        let original = text(from);
        for to in &all {
            let mut edited = original.clone();
            edited.set_text(to);
            assert_eq!(edited.text, lines(to), "{from:?} to {to:?}");
            let bytes = edited.encode().unwrap();
            assert_eq!(Text::decode(&bytes).unwrap().text, edited.text);
        }
        let mut same = original.clone();
        same.set_text(&original.text);
        assert_eq!(same, original, "{from:?}");
    }
}

/// `\r` and then `\n` with nothing between is one ending, so an edit must not put them together.
#[test]
fn an_empty_line_added_after_a_cr_is_not_lost() {
    for (from, to, expected) in [
        // The line between them is emptied.
        ("a\rb\nc", "a\n\nc", "a\r\rc"),
        // Empty lines are added.
        ("x\ny\r", "x\ny\n\n\n", "x\ny\r\r\r"),
    ] {
        let mut edited = text(from);
        edited.set_text(to);
        let bytes = edited.encode().unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), expected, "{from:?}");
    }
}

#[test]
fn endings_that_would_run_together_are_refused() {
    let mut built = text("a\r\n\n");
    built.endings = vec![LineEnding::Cr, LineEnding::Lf];
    built.text = "a\n\n".into();
    assert!(matches!(built.encode(), Err(Error::Newlines)));
    // Nor do two such pairs cancel out.
    built.endings = [LineEnding::Cr, LineEnding::Lf].repeat(2);
    built.text = "a\n\nb\n\n".into();
    assert!(matches!(built.encode(), Err(Error::Newlines)));
    // With something between them they stay two.
    built.endings.truncate(2);
    built.text = "a\nb\n".into();
    assert_eq!(built.encode().unwrap(), b"a\rb\n");
}

#[test]
fn what_is_not_utf8_text_is_not_opened() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    for bytes in [
        // UTF-16 with its mark, both ways round.
        &b"\xff\xfea\0"[..],
        b"\xfe\xff\0a",
        // Latin-1, a character cut in half, and binary.
        b"caf\xe9",
        b"caf\xc3",
        b"a\0b",
    ] {
        fs::write(&path, bytes).unwrap();
        assert!(
            matches!(File::open(&path), Err(Error::Encoding)),
            "{bytes:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn folders_and_missing_files_are_not_opened() {
    let directory = tempfile::tempdir().unwrap();
    assert!(matches!(File::open(directory.path()), Err(Error::NotFile)));
    assert!(matches!(
        File::open(directory.path().join("none.txt")),
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::NotFound
    ));
    assert_eq!(count(directory.path()), 0);
}

#[test]
fn empty_files_keep_having_or_lacking_a_mark() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    for start in ["", BOM] {
        fs::write(&path, start).unwrap();
        let mut file = File::open(&path).unwrap();
        for typed in ["typed", ""] {
            let mut edited = file.text().clone();
            edited.set_text(typed);
            file.save(edited, Overwrite::Never).unwrap();
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                format!("{start}{typed}")
            );
        }
    }
}

#[test]
fn saving_unchanged_text_does_not_touch_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "one\r\ntwo").unwrap();
    let mut file = File::open(&path).unwrap();
    // It would see the file being replaced, even by the same bytes.
    let witness = File::open(&path).unwrap();

    file.save(file.text().clone(), Overwrite::Never).unwrap();
    assert!(!witness.changed().unwrap());
    file.save(file.text().clone(), Overwrite::Always).unwrap();
    assert!(witness.changed().unwrap());
}

#[test]
fn the_size_limit_counts_the_bytes_written() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    // The mark takes three bytes, the letter one and the ending two.
    let contents = format!("{BOM}a\r\n");
    fs::write(&path, &contents).unwrap();
    assert!(matches!(
        File::options().max_bytes(5).open(&path),
        Err(Error::TooLarge(5))
    ));
    let mut file = File::options().max_bytes(6).open(&path).unwrap();
    let mut longer = file.text().clone();
    longer.set_text("ab\n");
    assert!(matches!(
        file.save(longer, Overwrite::Never),
        Err(Error::TooLarge(6))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), contents);
}

#[test]
fn a_read_only_file_is_not_saved_over_in_any_way() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();

    let mut file = File::open(&path).unwrap();
    assert!(file.is_readonly());
    for overwrite in [Overwrite::Never, Overwrite::Always] {
        assert!(matches!(
            file.save(text("mine"), overwrite),
            Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
        ));
    }
    assert_eq!(file.text().text, "original");
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(count(directory.path()), 1);
    // Windows cannot remove a read-only file with its folder.
    fs::set_permissions(&path, writable).unwrap();
}

#[test]
fn a_folder_that_took_the_files_place_is_left_alone() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();

    for overwrite in [Overwrite::Never, Overwrite::Always] {
        assert!(matches!(
            file.save(text("mine"), overwrite),
            Err(Error::NotFile)
        ));
    }
    assert!(matches!(file.recreate(text("mine")), Err(Error::Changed)));
    assert!(path.is_dir());
    assert_eq!(count(&path), 0);
}

#[test]
fn a_file_whose_folder_is_gone_cannot_be_recreated() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();
    fs::remove_dir_all(&folder).unwrap();

    assert!(matches!(file.changed(), Err(Error::Missing)));
    assert!(matches!(file.recreate(text("mine")), Err(Error::Io { .. })));
    assert_eq!(file.text().text, "original");
    assert!(!folder.exists());
}

#[test]
fn a_check_that_refuses_a_new_file_leaves_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    assert!(matches!(
        replace(&path, b"new", || Err(Error::Missing)),
        Err(Error::Missing)
    ));
    assert_eq!(count(directory.path()), 0);
}

#[cfg(windows)]
#[test]
fn replacing_keeps_attributes_and_other_streams() {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "old").unwrap();
    let stream = directory.path().join("a.txt:note");
    fs::write(&stream, "kept").unwrap();
    let hidden = std::process::Command::new("attrib")
        .arg("+h")
        .arg(&path)
        .status()
        .unwrap();
    assert!(hidden.success());

    replace(&path, b"new", || Ok(())).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert_eq!(fs::read_to_string(&stream).unwrap(), "kept");
    assert_ne!(fs::metadata(&path).unwrap().file_attributes() & HIDDEN, 0);
}

#[test]
fn surplus_endings_are_dropped_by_an_edit() {
    let mut built = text("a\r\nb");
    // The last line does not end, so the `\n` is not its ending.
    built.endings = vec![LineEnding::CrLf, LineEnding::Lf];
    built.endings.extend([LineEnding::Cr; 3]);
    assert!(matches!(built.encode(), Err(Error::Newlines)));
    built.set_text("x\nb\nc");
    assert_eq!(built.encode().unwrap(), b"x\r\nb\rc");
}

#[test]
fn an_opened_file_tells_what_it_was_opened_from() {
    // The published SHA-256 of "abc".
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "abc").unwrap();
    let mut file = File::open(&path).unwrap();
    assert_eq!(file.path(), fs::canonicalize(&path).unwrap());
    assert_eq!(file.baseline(), abc);
    assert!(!file.is_readonly());

    file.save(text("mine"), Overwrite::Never).unwrap();
    assert_eq!(file.baseline(), fingerprint(b"mine"));
    fs::remove_file(&path).unwrap();
    file.recreate(text("abc")).unwrap();
    assert_eq!(file.baseline(), abc);
}

#[test]
fn a_file_may_be_exactly_as_large_as_the_limit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "12345").unwrap();
    let mut file = File::options().max_bytes(5).open(&path).unwrap();
    file.save(text("abcde"), Overwrite::Never).unwrap();
    assert_eq!(read_bytes(&path, 5).unwrap(), b"abcde");
    assert!(matches!(read_bytes(&path, 4), Err(Error::TooLarge(4))));
}

#[test]
fn the_limit_is_described_in_whole_units_only() {
    const MIB: u64 = 1024 * 1024;
    for (limit, described) in [
        (0, "0 bytes"),
        (5, "5 bytes"),
        (MIB - 1, "1048575 bytes"),
        (MIB, "1 MiB"),
        (MIB + 1, "1048577 bytes"),
        (64 * MIB, "64 MiB"),
    ] {
        assert_eq!(
            Error::TooLarge(limit).to_string(),
            format!("Files larger than {described} are not supported")
        );
    }
}

#[test]
fn an_error_of_the_callers_own_check_names_no_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let error = replace(&path, b"new", || Err(std::io::Error::other("mine").into())).unwrap_err();
    assert_eq!(error.to_string(), "File I/O failed");
    assert!(
        matches!(&error, Error::Io { path: None, source, .. } if source.to_string() == "mine"),
        "{error:?}"
    );
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(count(directory.path()), 1);
}

#[test]
fn another_hard_link_keeps_the_old_contents() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    let link = directory.path().join("link.txt");
    fs::write(&path, "old").unwrap();
    if fs::hard_link(&path, &link).is_err() {
        return; // Not every filesystem has them.
    }
    replace(&path, b"new", || Ok(())).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert_eq!(fs::read(&link).unwrap(), b"old");
}

#[test]
fn only_one_of_many_creates_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    let start = std::sync::Barrier::new(8);
    let created: Vec<u8> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|id: u8| {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    start.wait();
                    create_new(path, &[id]).is_ok().then_some(id)
                })
            })
            .collect();
        threads
            .into_iter()
            .filter_map(|thread| thread.join().unwrap())
            .collect()
    });
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(fs::read(&path).unwrap(), created);
    assert_eq!(count(directory.path()), 1);
}

/// On Windows the name is gone for a moment while the file is replaced.
#[cfg(unix)]
#[test]
fn a_reader_never_sees_a_partly_written_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    let versions = [vec![b'a'; 300_000], vec![b'b'; 200_000]];
    fs::write(&path, &versions[0]).unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for contents in versions.iter().cycle().take(50) {
                replace(&path, contents, || Ok(())).unwrap();
            }
        });
        while !writer.is_finished() {
            assert!(versions.contains(&fs::read(&path).unwrap()));
        }
    });
}

/// Opening a pipe would wait for someone at its other end.
#[cfg(unix)]
#[test]
fn a_pipe_is_neither_opened_nor_replaced() {
    use std::os::unix::fs::FileTypeExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&path).status();
    assert!(made.unwrap().success());
    assert!(matches!(File::open(&path), Err(Error::NotFile)));
    assert!(matches!(
        replace(&path, b"x", || Ok(())),
        Err(Error::NotFile)
    ));
    assert!(fs::metadata(&path).unwrap().file_type().is_fifo());
    assert_eq!(count(directory.path()), 1);
}

/// Linux says that files in `/proc` are empty, so only reading one shows how large it is.
#[cfg(target_os = "linux")]
#[test]
fn a_file_larger_than_it_claims_is_still_limited() {
    let path = "/proc/self/status";
    assert_eq!(fs::metadata(path).unwrap().len(), 0);
    assert!(matches!(read_bytes(path, 10), Err(Error::TooLarge(10))));
}

/// As on most Windows and macOS disks.
#[test]
fn a_name_in_another_case_is_the_same_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("notes.txt");
    let other = directory.path().join("NOTES.TXT");
    fs::write(&path, "one").unwrap();
    if !other.exists() {
        return; // This disk tells them apart.
    }
    let mut file = File::open(&other).unwrap();
    file.save(text("two"), Overwrite::Never).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"two");
    assert!(create_new(&other, b"new").is_err());
    replace(&other, b"three", || Ok(())).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"three");
    assert_eq!(count(directory.path()), 1);
}

/// macOS disks take `é` as one character and as `e` with an accent for the same name.
#[cfg(target_os = "macos")]
#[test]
fn a_name_with_its_accents_written_apart_is_the_same_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("caf\u{e9}.txt");
    let other = directory.path().join("cafe\u{301}.txt");
    fs::write(&path, "one").unwrap();
    if !other.exists() {
        return; // Not every filesystem does.
    }
    let mut file = File::open(&other).unwrap();
    file.save(text("two"), Overwrite::Never).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"two");
    assert!(create_new(&other, b"new").is_err());
    replace(&other, b"three", || Ok(())).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"three");
    assert_eq!(count(directory.path()), 1);
}

/// Runs a program of the system, not one of the same name that was installed over it.
#[cfg(target_os = "macos")]
fn run(program: &str, arguments: &[&str], path: &Path) {
    let output = std::process::Command::new(program)
        .args(arguments)
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// The entries of a file's access control list, one to a line.
#[cfg(target_os = "macos")]
fn entries(path: &Path) -> Vec<String> {
    let output = std::process::Command::new("/bin/ls")
        .arg("-le")
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let listed = String::from_utf8(output.stdout).unwrap();
    listed.lines().skip(1).map(str::to_owned).collect()
}

#[cfg(target_os = "macos")]
#[test]
fn replacing_keeps_an_access_control_list_in_order() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "old").unwrap();
    run("/bin/chmod", &["+a", "daemon allow read"], &path);
    run("/bin/chmod", &["+a", "nobody deny read,execute"], &path);
    let before = entries(&path);
    assert_eq!(before.len(), 2, "{before:?}");

    replace(&path, b"new", || Ok(())).unwrap();
    assert_eq!(entries(&path), before);
    let mut file = File::open(&path).unwrap();
    file.save(text("newer"), Overwrite::Never).unwrap();
    assert_eq!(entries(&path), before);
    assert_eq!(fs::read(&path).unwrap(), b"newer");
}

#[cfg(target_os = "macos")]
#[test]
fn only_an_ordinary_new_file_takes_on_the_folders_access_control_list() {
    let directory = tempfile::tempdir().unwrap();
    let in_folder = |name| directory.path().join(name);
    fs::write(in_folder("old.txt"), "old").unwrap();
    let inherited = "everyone allow read,write,file_inherit";
    run("/bin/chmod", &["+a", inherited], directory.path());

    create_new(in_folder("new.txt"), b"new").unwrap();
    assert_eq!(entries(&in_folder("new.txt")).len(), 1);

    let mut file = File::open(in_folder("old.txt")).unwrap();
    file.save(text("saved"), Overwrite::Never).unwrap();
    assert_eq!(entries(&in_folder("old.txt")), [""; 0]);
    safe_text_file::replace_private(in_folder("private.txt"), b"mine").unwrap();
    assert_eq!(entries(&in_folder("private.txt")), [""; 0]);
}

/// The temporary file has the same list, yet must not be left behind.
#[cfg(target_os = "macos")]
#[test]
fn a_file_that_may_not_be_deleted_leaves_no_temporary_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "old").unwrap();
    run("/bin/chmod", &["+a", "everyone deny delete"], &path);
    let refused = replace(&path, b"new", || Err(Error::Changed));
    let replaced = replace(&path, b"new", || Ok(()));
    let left = count(directory.path());
    let contents = fs::read(&path).unwrap();
    run("/bin/chmod", &["-N"], &path);

    assert!(matches!(refused, Err(Error::Changed)));
    // Replacing a file takes the right to delete it.
    assert!(
        matches!(&replaced, Err(Error::Io { path: Some(named), .. }) if *named == path),
        "{replaced:?}"
    );
    assert_eq!(contents, b"old");
    assert_eq!(left, 1);
}

/// Neither shows in the permission bits. The flag is what Finder sets for "Locked".
#[cfg(target_os = "macos")]
#[test]
fn a_locked_file_or_one_protected_by_an_access_control_list_is_not_replaced() {
    use std::os::unix::fs::MetadataExt;
    for (program, protect, release) in [
        ("/usr/bin/chflags", &["uchg"][..], &["nouchg"][..]),
        ("/bin/chmod", &["+a", "everyone deny write"], &["-N"]),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.txt");
        fs::write(&path, "original").unwrap();
        if fs::metadata(&path).unwrap().uid() == 0 {
            return; // An access control list does not stop root.
        }
        run(program, protect, &path);
        assert!(!fs::metadata(&path).unwrap().permissions().readonly());

        let mut file = File::open(&path).unwrap();
        let readonly = file.is_readonly();
        let results = [
            file.save(text("mine"), Overwrite::Always),
            replace(&path, b"mine", || Ok(())),
            safe_text_file::replace_private(&path, b"mine"),
        ];
        // First, as a locked file cannot be removed with its folder.
        run(program, release, &path);
        assert!(readonly, "{program}");
        for result in results {
            assert!(
                matches!(
                    &result,
                    Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
                ),
                "{program}: {result:?}"
            );
        }
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(count(directory.path()), 1);

        // Once it is released the same save succeeds.
        file.save(text("mine"), Overwrite::Never).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"mine");
    }
}

/// The read-only attribute is not set, but an access control list forbids writing.
#[cfg(windows)]
#[test]
fn a_file_protected_by_an_access_control_list_is_not_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    // S-1-1-0 is everyone, whatever the language of the system; WD is writing data.
    let denied = std::process::Command::new("icacls")
        .arg(&path)
        .args(["/deny", "*S-1-1-0:(WD)"])
        .output()
        .unwrap();
    assert!(denied.status.success(), "{denied:?}");
    assert!(!fs::metadata(&path).unwrap().permissions().readonly());

    let mut file = File::open(&path).unwrap();
    assert!(file.is_readonly());
    for result in [
        file.save(text("mine"), Overwrite::Always),
        replace(&path, b"mine", || Ok(())),
    ] {
        assert!(matches!(
            result,
            Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
        ));
    }
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(count(directory.path()), 1);
}

#[cfg(windows)]
#[test]
fn a_file_in_use_is_reported_as_that() {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARING_VIOLATION: i32 = 32;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();
    let user = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    // Not as missing, changed or read-only.
    for result in [
        file.changed().map(drop),
        file.save(text("mine"), Overwrite::Never),
        file.save(text("mine"), Overwrite::Always),
    ] {
        assert!(
            matches!(
                &result,
                Err(Error::Io { source, .. }) if source.raw_os_error() == Some(SHARING_VIOLATION)
            ),
            "{result:?}"
        );
    }
    drop(user);
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(count(directory.path()), 1);
    // Once it is free the same save succeeds.
    file.save(text("mine"), Overwrite::Never).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"mine");
}

#[test]
fn line_ending_strings_match_their_characters() {
    assert_eq!(LineEnding::Lf.as_str(), "\n");
    assert_eq!(LineEnding::CrLf.as_str(), "\r\n");
    assert_eq!(LineEnding::Cr.as_str(), "\r");
}

#[test]
fn edge_case_boms_and_nul_bytes_are_decoded_or_refused() {
    let only_bom = Text::decode(b"\xef\xbb\xbf").unwrap();
    assert!(only_bom.bom);
    assert_eq!(only_bom.text, "");
    assert!(only_bom.endings.is_empty());
    assert_eq!(only_bom.encode().unwrap(), b"\xef\xbb\xbf");

    let interior = Text::decode(b"a\xef\xbb\xbfb").unwrap();
    assert!(!interior.bom);
    assert_eq!(interior.text, format!("a{BOM}b"));
    assert_eq!(interior.encode().unwrap(), b"a\xef\xbb\xbfb");

    let double = Text::decode(b"\xef\xbb\xbf\xef\xbb\xbf").unwrap();
    assert!(double.bom);
    assert_eq!(double.text, BOM);
    assert_eq!(double.encode().unwrap(), b"\xef\xbb\xbf\xef\xbb\xbf");

    for bad in [
        &b"\xef"[..],
        b"\xef\xbb",
        b"\xef\xbb\xbf\xff",
        b"\xef\xbb\xbf\0",
        b"\0",
        b"abc\0",
    ] {
        assert!(matches!(Text::decode(bad), Err(Error::Encoding)), "{bad:?}");
    }
}

#[test]
fn multibyte_unicode_roundtrips_with_every_ending_and_bom() {
    let contents = format!("{BOM}日本語\r\n😀🚀\r한글\n끝");
    let decoded = Text::decode(contents.as_bytes()).unwrap();
    assert!(decoded.bom);
    assert_eq!(decoded.text, "日本語\n😀🚀\n한글\n끝");
    assert_eq!(
        decoded.endings,
        [LineEnding::CrLf, LineEnding::Cr, LineEnding::Lf]
    );
    assert_eq!(decoded.encode().unwrap(), contents.as_bytes());
}

#[test]
fn encode_rejects_cr_in_text_and_checks_nul_before_newlines() {
    for cr_text in [
        Text {
            text: "a\rb".into(),
            endings: vec![],
            bom: false,
        },
        Text {
            text: "a\r\nb".into(),
            endings: vec![LineEnding::Lf],
            bom: false,
        },
    ] {
        assert!(matches!(cr_text.encode(), Err(Error::Newlines)));
    }

    let nul_and_bad_endings = Text {
        text: "a\0\nb".into(),
        endings: vec![],
        bom: false,
    };
    assert!(matches!(nul_and_bad_endings.encode(), Err(Error::Nul)));
}

#[test]
fn encode_rejects_cr_followed_by_lf_with_empty_lines_in_more_positions() {
    for (body, endings) in [
        ("\n\n", vec![LineEnding::Cr, LineEnding::Lf]),
        (
            "a\n\n\nb",
            vec![LineEnding::Cr, LineEnding::Cr, LineEnding::Lf],
        ),
        (
            "a\n\n\nb",
            vec![LineEnding::Lf, LineEnding::Cr, LineEnding::Lf],
        ),
        (
            "a\n\n\n",
            vec![LineEnding::Cr, LineEnding::Lf, LineEnding::Cr],
        ),
    ] {
        let built = Text {
            text: body.into(),
            endings,
            bom: false,
        };
        assert!(matches!(built.encode(), Err(Error::Newlines)), "{body:?}");
    }

    let lf_then_cr = Text {
        text: "a\n\nb".into(),
        endings: vec![LineEnding::Lf, LineEnding::Cr],
        bom: false,
    };
    let encoded = lf_then_cr.encode().unwrap();
    assert_eq!(encoded, b"a\n\rb");
    assert_eq!(Text::decode(&encoded).unwrap(), lf_then_cr);
}

#[test]
fn set_text_handles_empty_line_runs_short_endings_and_bom() {
    let mut run = text("a\rb\nc\nd\ne");
    run.set_text("a\n\n\n\ne");
    assert_eq!(run.encode().unwrap(), b"a\r\r\r\re");

    let mut interrupted = text("a\rb\nc\nd");
    interrupted.set_text("a\n\nc\n\nd");
    assert_eq!(interrupted.encode().unwrap(), b"a\r\rc\n\nd");

    let mut short = Text {
        text: "a\nb\nc\n".into(),
        endings: vec![LineEnding::CrLf],
        bom: true,
    };
    short.set_text("a\nb\nc\n");
    assert!(short.bom);
    assert_eq!(
        short.encode().unwrap(),
        format!("{BOM}a\r\nb\r\nc\r\n").as_bytes()
    );

    let mut with_cr = Text {
        text: "a\rb".into(),
        endings: vec![],
        bom: false,
    };
    with_cr.set_text("a\nb");
    assert_eq!(with_cr.encode().unwrap(), b"a\nb");
}

#[test]
fn set_text_preserves_trailing_lines_and_handles_trailing_newline_changes() {
    // First line changes and grows while trailing lines stay identical.
    let mut edited = text("old\r\ntail1\ntail2\r\n");
    edited.set_text("new1\nnew2\ntail1\ntail2\n");
    assert_eq!(
        edited.encode().unwrap(),
        b"new1\r\nnew2\r\ntail1\ntail2\r\n"
    );

    // Removing a trailing newline.
    let mut trimmed = text("a\r\nb\n");
    trimmed.set_text("a\nb");
    assert_eq!(trimmed.encode().unwrap(), b"a\r\nb");

    // Adding a trailing newline to a file without one.
    let mut extended = text("a\r\nb");
    extended.set_text("a\nb\n");
    assert_eq!(extended.encode().unwrap(), b"a\r\nb\r\n");
}

#[test]
fn set_text_breaks_usual_ending_ties_by_first_appearance() {
    for (from, to, expected) in [
        ("a\r\nb\n", "x\ny\nz\nw", "x\r\ny\nz\r\nw"),
        ("a\rb\r\n", "x\ny\nz\nw", "x\ry\r\nz\rw"),
    ] {
        let mut edited = text(from);
        edited.set_text(to);
        assert_eq!(
            String::from_utf8(edited.encode().unwrap()).unwrap(),
            expected,
            "{from:?}"
        );
    }
}

#[test]
fn fingerprint_of_empty_bytes_matches_sha256() {
    assert_eq!(
        fingerprint(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn zero_byte_limit_allows_only_empty_files() {
    let directory = tempfile::tempdir().unwrap();
    let empty = directory.path().join("empty.txt");
    let non_empty = directory.path().join("one.txt");
    fs::write(&empty, b"").unwrap();
    fs::write(&non_empty, b"a").unwrap();

    assert_eq!(read_bytes(&empty, 0).unwrap(), b"");
    assert!(matches!(read_bytes(&non_empty, 0), Err(Error::TooLarge(0))));

    let mut file = File::options().max_bytes(0).open(&empty).unwrap();
    file.save(text(""), Overwrite::Never).unwrap();
    assert!(matches!(
        file.save(text("a"), Overwrite::Never),
        Err(Error::TooLarge(0))
    ));
    assert_eq!(fs::read(&empty).unwrap(), b"");
}

#[test]
fn read_bytes_rejects_folders_and_missing_files() {
    let directory = tempfile::tempdir().unwrap();
    assert!(matches!(
        read_bytes(directory.path(), 1024),
        Err(Error::NotFile)
    ));
    let missing = directory.path().join("missing.txt");
    assert!(matches!(
        read_bytes(&missing, 1024),
        Err(Error::Io { path: Some(named), source, .. })
            if named == missing && source.kind() == ErrorKind::NotFound
    ));
}

#[test]
fn empty_bytes_can_be_written_by_every_write_function() {
    let directory = tempfile::tempdir().unwrap();
    let created = directory.path().join("created.txt");
    let replaced = directory.path().join("replaced.txt");
    let private = directory.path().join("private.txt");

    create_new(&created, b"").unwrap();
    assert_eq!(fs::read(&created).unwrap(), b"");

    replace(&replaced, b"", || Ok(())).unwrap();
    assert_eq!(fs::read(&replaced).unwrap(), b"");
    replace(&replaced, b"data", || Ok(())).unwrap();
    replace(&replaced, b"", || Ok(())).unwrap();
    assert_eq!(fs::read(&replaced).unwrap(), b"");

    safe_text_file::replace_private(&private, b"").unwrap();
    assert_eq!(fs::read(&private).unwrap(), b"");
}

#[test]
fn create_new_refuses_missing_parent_and_handles_long_names() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("absent").join("a.txt");
    let error = create_new(&missing, b"x").unwrap_err();
    assert!(matches!(
        &error,
        Error::Io { path: Some(named), source, .. }
            if named == &missing && source.kind() == ErrorKind::NotFound
    ));
    assert!(!directory.path().join("absent").exists());

    let long_name = directory.path().join(format!("{}.txt", "z".repeat(80)));
    create_new(&long_name, b"ok").unwrap();
    assert_eq!(fs::read(&long_name).unwrap(), b"ok");
    assert_eq!(count(directory.path()), 1);
}

#[test]
fn replace_runs_check_against_the_old_contents_and_skips_it_when_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "old").unwrap();

    let mut observed = Vec::new();
    replace(&path, b"new", || {
        observed = fs::read(&path)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(observed, b"old");
    assert_eq!(fs::read(&path).unwrap(), b"new");

    // A folder target fails before invoking `check`.
    let folder = directory.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let mut called = false;
    assert!(matches!(
        replace(&folder, b"new", || {
            called = true;
            Err(Error::Changed)
        }),
        Err(Error::NotFile)
    ));
    assert!(!called);

    // A read-only target also fails before invoking `check`.
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let mut called = false;
    let result = replace(&path, b"newer", || {
        called = true;
        Err(Error::Changed)
    });
    fs::set_permissions(&path, writable).unwrap();
    assert!(matches!(
        result,
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
    ));
    assert!(!called);
    assert_eq!(fs::read(&path).unwrap(), b"new");
}

#[test]
fn replace_private_refuses_folders_and_read_only_files() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("folder");
    fs::create_dir(&folder).unwrap();
    assert!(matches!(
        safe_text_file::replace_private(&folder, b"x"),
        Err(Error::NotFile)
    ));
    assert!(folder.is_dir());

    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let result = safe_text_file::replace_private(&path, b"mine");
    fs::set_permissions(&path, writable).unwrap();
    assert!(matches!(
        result,
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
    ));
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(count(directory.path()), 2);
}

#[test]
fn save_and_recreate_check_order_and_invalid_inputs() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();

    let nul = Text {
        text: "a\0b".into(),
        endings: vec![],
        bom: false,
    };
    let bad_newlines = Text {
        text: "a\nb".into(),
        endings: vec![],
        bom: false,
    };

    assert!(matches!(
        file.save(nul.clone(), Overwrite::Never),
        Err(Error::Nul)
    ));
    assert!(matches!(
        file.save(bad_newlines.clone(), Overwrite::Never),
        Err(Error::Newlines)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"original");

    // `recreate` validates text before checking whether the path exists.
    assert!(matches!(file.recreate(nul), Err(Error::Nul)));
    assert!(matches!(file.recreate(bad_newlines), Err(Error::Newlines)));
    assert!(matches!(file.recreate(text("ok")), Err(Error::Changed)));
    assert_eq!(fs::read(&path).unwrap(), b"original");

    // `save` checks for outside changes or deletion before encoding.
    fs::write(&path, "external").unwrap();
    let nul2 = Text {
        text: "a\0b".into(),
        endings: vec![],
        bom: false,
    };
    assert!(matches!(
        file.save(nul2.clone(), Overwrite::Never),
        Err(Error::Changed)
    ));
    fs::remove_file(&path).unwrap();
    assert!(matches!(
        file.save(nul2, Overwrite::Never),
        Err(Error::Missing)
    ));
}

#[test]
fn recreating_a_deleted_readonly_file_clears_is_readonly() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();

    let mut file = File::open(&path).unwrap();
    assert!(file.is_readonly());

    fs::set_permissions(&path, writable).unwrap();
    fs::remove_file(&path).unwrap();
    file.recreate(text("again")).unwrap();
    assert!(!file.is_readonly());
    assert_eq!(fs::read(&path).unwrap(), b"again");
    file.save(text("saved"), Overwrite::Never).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"saved");
}

#[test]
fn saving_clears_is_readonly_once_the_file_can_be_written() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);

    // Made writable again by someone else, then deleted by someone else.
    for deleted in [false, true] {
        fs::set_permissions(&path, readonly.clone()).unwrap();
        let mut file = File::open(&path).unwrap();
        assert!(file.is_readonly());
        fs::set_permissions(&path, writable.clone()).unwrap();
        if deleted {
            fs::remove_file(&path).unwrap();
        }
        file.save(text("saved"), Overwrite::Always).unwrap();
        assert!(!file.is_readonly(), "deleted: {deleted}");
        fs::write(&path, "original").unwrap();
    }
}

#[test]
fn save_refuses_a_file_that_became_readonly_or_too_large_after_opening() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "one").unwrap();
    let mut file = File::options().max_bytes(5).open(&path).unwrap();
    assert!(!file.is_readonly());

    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let rev_res = file.external_revision().unwrap();
    assert_eq!(rev_res, None);
    let results = [
        file.save(text("two"), Overwrite::Never),
        file.save(text("two"), Overwrite::Always),
    ];
    fs::set_permissions(&path, writable).unwrap();
    for result in results {
        assert!(matches!(
            result,
            Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
        ));
    }
    assert_eq!(fs::read(&path).unwrap(), b"one");

    // Also refuse `Overwrite::Revision` on a read-only changed file.
    fs::write(&path, "two").unwrap();
    let seen = file.external_revision().unwrap().unwrap();
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let result = file.save(text("mine"), Overwrite::Revision(&seen));
    fs::set_permissions(&path, writable).unwrap();
    assert!(matches!(
        result,
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
    ));
    assert_eq!(fs::read(&path).unwrap(), b"two");

    // File growing beyond `max_bytes` causes `external_revision` and `save` to report `TooLarge`.
    fs::write(&path, "far too large").unwrap();
    assert!(matches!(file.external_revision(), Err(Error::TooLarge(5))));
    assert!(matches!(
        file.save(text("ok"), Overwrite::Revision(&seen)),
        Err(Error::TooLarge(5))
    ));
}

#[test]
fn save_with_overwrite_always_fails_when_the_parent_folder_is_gone() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();
    fs::remove_dir_all(&folder).unwrap();

    assert!(matches!(
        file.save(text("mine"), Overwrite::Always),
        Err(Error::Io { path: Some(_), .. })
    ));
    assert!(!folder.exists());
}

#[test]
fn every_error_variant_has_a_clear_message() {
    for (error, expected) in [
        (
            Error::Encoding,
            "Only UTF-8 text is supported; the file was not changed",
        ),
        (
            Error::Changed,
            "The file changed on disk. Reload, save a copy, or explicitly overwrite it",
        ),
        (
            Error::Missing,
            "The file no longer exists. Save As or explicitly recreate it",
        ),
        (Error::Newlines, "Invalid newline metadata"),
        (
            Error::Nul,
            "The text contains a NUL character, which is not supported",
        ),
        (Error::NotFile, "The target is not a regular file"),
    ] {
        assert_eq!(error.to_string(), expected);
        assert!(std::error::Error::source(&error).is_none());
    }
}

#[test]
fn only_one_of_many_saving_as_a_new_file_creates_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    let start = std::sync::Barrier::new(8);
    let created: Vec<File> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|id: usize| {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    start.wait();
                    File::save_as(path, text(&id.to_string()), Overwrite::Never).ok()
                })
            })
            .collect();
        threads
            .into_iter()
            .filter_map(|thread| thread.join().unwrap())
            .collect()
    });
    // The winner has what it wrote, and the others touched nothing.
    assert_eq!(created.len(), 1);
    assert_eq!(fs::read(&path).unwrap(), created[0].text().text.as_bytes());
    assert!(!created[0].changed().unwrap());
    assert_eq!(count(directory.path()), 1);
}

#[test]
fn saving_as_over_a_read_only_file_changes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();

    let seen = File::open(&path).unwrap().baseline().to_owned();
    let revision = format!("{seen}:0");
    let results = [
        File::save_as(&path, text("mine"), Overwrite::Never).map(drop),
        File::save_as(&path, text("mine"), Overwrite::Always).map(drop),
        File::save_as(&path, text("mine"), Overwrite::Revision(&revision)).map(drop),
    ];
    let content = fs::read(&path).unwrap();
    let files = count(directory.path());
    fs::set_permissions(&path, writable).unwrap();
    for result in &results {
        assert!(result.is_err(), "{result:?}");
    }
    assert!(matches!(
        &results[1],
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
    ));
    assert_eq!(content, b"original");
    assert_eq!(files, 1);
}

#[cfg(unix)]
#[test]
fn saving_as_keeps_the_permissions_of_the_file_it_replaces() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

    File::save_as(&path, text("mine"), Overwrite::Always).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"mine");
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o640);

    // A new file is as any other, and not private.
    let other = directory.path().join("b.txt");
    File::save_as(&other, text("new"), Overwrite::Never).unwrap();
    let new = fs::metadata(&other).unwrap().permissions().mode();
    assert_eq!(new & 0o600, 0o600);
}

#[cfg(target_os = "linux")]
#[test]
fn saving_as_keeps_an_access_control_list() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    // Not every filesystem has them. Where there are none, there is nothing to keep.
    let Ok(set) = std::process::Command::new("setfacl")
        .args(["-m", "u:nobody:r"])
        .arg(&path)
        .status()
    else {
        return;
    };
    if !set.success() {
        return;
    }
    let listing = |path: &Path| {
        let output = std::process::Command::new("getfacl")
            .arg("-c")
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let before = listing(&path);
    assert!(before.contains("user:nobody:r--"), "{before}");

    File::save_as(&path, text("mine"), Overwrite::Always).unwrap();
    assert_eq!(listing(&path), before);
    assert_eq!(fs::read(&path).unwrap(), b"mine");
}

#[cfg(target_os = "macos")]
#[test]
fn saving_as_keeps_an_access_control_list() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "old").unwrap();
    run("/bin/chmod", &["+a", "daemon allow read"], &path);
    let before = entries(&path);
    assert_eq!(before.len(), 1, "{before:?}");

    File::save_as(&path, text("new"), Overwrite::Always).unwrap();
    assert_eq!(entries(&path), before);
    assert_eq!(fs::read(&path).unwrap(), b"new");
}

#[test]
fn saving_as_a_long_name_works() {
    let directory = tempfile::tempdir().unwrap();
    // Longer than Windows takes without `\\?\`, in folders that are not too long for others.
    let mut folder = directory.path().to_path_buf();
    for _ in 0..4 {
        folder.push("d".repeat(60));
    }
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join(format!("{}.txt", "z".repeat(80)));
    assert!(cfg!(not(windows)) || path.as_os_str().len() > 260);

    let mut file = File::save_as(&path, text("one"), Overwrite::Never).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"one");
    file.save(text("two"), Overwrite::Never).unwrap();
    let again = File::save_as(&path, text("three"), Overwrite::Always).unwrap();
    assert_eq!(again.path(), file.path());
    assert!(file.changed().unwrap());
    assert!(!again.changed().unwrap());
    assert_eq!(count(&folder), 1);
}

#[test]
fn an_external_copy_over_the_limit_is_refused_but_still_has_a_revision() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "one").unwrap();
    let mut file = File::options().max_bytes(5).open(&path).unwrap();

    fs::write(&path, "far too long").unwrap();
    assert!(matches!(file.external_copy(), Err(Error::TooLarge(5))));
    assert!(matches!(file.external_revision(), Err(Error::TooLarge(5))));
    assert!(matches!(file.save(text("mine"), Overwrite::Always), Ok(())));
    assert_eq!(fs::read(&path).unwrap(), b"mine");
}

#[test]
fn a_resumed_read_only_file_says_so_and_is_not_saved_over() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.txt");
    fs::write(&path, "original").unwrap();
    let baseline = File::open(&path).unwrap().baseline().to_owned();
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();

    let mut file = File::resume(&path, &baseline).unwrap();
    let saved = file.save(text("mine"), Overwrite::Never);
    let content = fs::read(&path).unwrap();
    let is_readonly = file.is_readonly();
    fs::set_permissions(&path, writable).unwrap();
    assert!(is_readonly);
    assert!(matches!(
        saved,
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied
    ));
    assert_eq!(content, b"original");
}

#[cfg(unix)]
#[test]
fn saving_as_replaces_a_dangling_symlink_only_when_told_to() {
    let directory = tempfile::tempdir().unwrap();
    let link = directory.path().join("link.txt");
    std::os::unix::fs::symlink(directory.path().join("absent.txt"), &link).unwrap();

    for overwrite in [Overwrite::Never, Overwrite::Revision("any")] {
        assert!(File::save_as(&link, text("one"), overwrite).is_err());
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    }
    let file = File::save_as(&link, text("one"), Overwrite::Always).unwrap();
    assert!(!fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(fs::read(&link).unwrap(), b"one");
    assert_eq!(file.path(), fs::canonicalize(&link).unwrap());
    assert!(!directory.path().join("absent.txt").exists());
    assert_eq!(count(directory.path()), 1);
}
