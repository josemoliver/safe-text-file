//! The main promises on drives that can do less than the system's own, or do it differently.
//!
//! Tests of network drives that need a server are ignored unless asked for; the `network-drives`
//! job in `.github/workflows/ci.yml` sets one up.
//!
//! To try your own NAS or file server, set `STF_DRIVE` to a folder on it and run
//! `cargo test --test drives -- --ignored mounted`. It works in a new folder there, and removes it.
//! If the same folder can be reached another way, such as from a second mount, set `STF_SERVED`
//! to that, so that outside changes come from elsewhere.

use safe_text_file::{Error, File, Overwrite, Text, create_new, replace, replace_private};
use std::{fs, io::ErrorKind, path::Path};

fn text(contents: &str) -> Text {
    Text::decode(contents.as_bytes()).unwrap()
}

/// The files in a folder, without those that macOS adds where attributes cannot be stored.
fn names(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with("._"))
        .collect()
}

/// `outside` is the same folder as another program might reach it.
fn keeps_its_promises(folder: &Path, outside: &Path) {
    let path = folder.join("a.txt");
    let theirs = outside.join("a.txt");

    // A new file appears once, and is not overwritten by another.
    create_new(&path, b"first\r\n").unwrap();
    let again = create_new(&path, b"second");
    assert!(
        matches!(&again, Err(Error::Io { source, .. }) if source.kind() == ErrorKind::AlreadyExists),
        "{again:?}"
    );
    assert_eq!(fs::read(&theirs).unwrap(), b"first\r\n");

    // What we wrote ourselves is not an outside change.
    let mut file = File::open(&path).unwrap();
    assert!(!file.is_readonly());
    for typed in ["one\n", "one\ntwo\n"] {
        assert!(!file.changed().unwrap());
        let mut edited = file.text().clone();
        edited.set_text(typed);
        file.save(edited, Overwrite::Never).unwrap();
    }
    assert!(!file.changed().unwrap());
    assert_eq!(fs::read(&theirs).unwrap(), b"one\r\ntwo\r\n");

    // One of the same size is, and can be replaced once it has been seen.
    fs::write(&theirs, b"ONE\r\nTWO\r\n").unwrap();
    let stale = file.save(text("mine"), Overwrite::Never);
    assert!(matches!(stale, Err(Error::Changed)), "{stale:?}");
    let seen = file.external_revision().unwrap().unwrap();
    file.save(text("mine"), Overwrite::Revision(&seen)).unwrap();
    assert_eq!(fs::read(&theirs).unwrap(), b"mine");

    // A deleted file is missing, and is written again only if nothing took its place.
    fs::remove_file(&theirs).unwrap();
    let gone = file.save(text("again"), Overwrite::Never);
    assert!(matches!(gone, Err(Error::Missing)), "{gone:?}");
    fs::write(&theirs, b"theirs").unwrap();
    assert!(matches!(file.recreate(text("again")), Err(Error::Changed)));
    assert_eq!(fs::read(&theirs).unwrap(), b"theirs");
    fs::remove_file(&theirs).unwrap();
    // A network client may take a moment to see that another deleted a file. Until then it
    // refuses, which is the safe way to be wrong.
    let start = std::time::Instant::now();
    while let Err(error) = file.recreate(text("again")) {
        assert!(matches!(error, Error::Changed), "{error:?}");
        assert!(start.elapsed().as_secs() < 10);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!file.changed().unwrap());

    // Saving under a name, to a new file and over one that was agreed to.
    let saved_as = outside.join("b.txt");
    let mut renamed =
        File::save_as(folder.join("b.txt"), text("as\r\n"), Overwrite::Never).unwrap();
    assert_eq!(fs::read(&saved_as).unwrap(), b"as\r\n");
    assert!(!renamed.changed().unwrap());
    renamed.save(text("more"), Overwrite::Never).unwrap();
    let refused = File::save_as(folder.join("b.txt"), text("no"), Overwrite::Never);
    assert!(
        matches!(&refused, Err(Error::Io { source, .. }) if source.kind() == ErrorKind::AlreadyExists),
        "{refused:?}"
    );
    // The same size, as above: a client that has not noticed a longer file reads it wrongly.
    fs::write(&saved_as, b"MORE").unwrap();
    let copy = renamed.external_copy().unwrap().unwrap();
    assert_eq!(copy.text, text("MORE"));
    let mut resumed = File::resume(folder.join("b.txt"), renamed.baseline()).unwrap();
    assert!(resumed.changed().unwrap());
    resumed
        .save(text("yours"), Overwrite::Revision(&copy.revision))
        .unwrap();
    File::save_as(folder.join("b.txt"), text("final"), Overwrite::Always).unwrap();
    assert_eq!(fs::read(&saved_as).unwrap(), b"final");
    fs::remove_file(&saved_as).unwrap();

    // Other ways to write, and a refusal.
    replace(&path, b"replaced", || Ok(())).unwrap();
    replace_private(&path, b"private").unwrap();
    assert!(matches!(
        replace(&path, b"refused", || Err(Error::Changed)),
        Err(Error::Changed)
    ));
    assert_eq!(fs::read(&theirs).unwrap(), b"private");
    // A network client may tidy up a moment after a call returns.
    let start = std::time::Instant::now();
    while names(outside) != ["a.txt"] {
        assert!(start.elapsed().as_secs() < 10, "{:?}", names(outside));
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// This computer's own disk, reached as a network drive through the share for administrators.
#[cfg(windows)]
#[test]
fn a_windows_share_keeps_its_promises() {
    let directory = tempfile::tempdir().unwrap();
    let local = directory.path();
    let (drive, rest) = local.to_str().unwrap().split_once(":\\").unwrap();
    let share = std::path::PathBuf::from(format!(r"\\localhost\{drive}$\{rest}"));
    if let Err(error) = fs::read_dir(&share) {
        // Only administrators may use it, and it can be turned off. CI must not pass untested.
        assert!(std::env::var_os("CI").is_none(), "{error}");
        return;
    }
    keeps_its_promises(&share, local);

    // A path too long for the older form.
    let mut long = share;
    long.extend(["d".repeat(100), "d".repeat(100), "d".repeat(100)]);
    fs::create_dir_all(&long).unwrap();
    keeps_its_promises(&long, &long);
}

/// Like many network drives, it has no hard links, owners, permissions or access control lists.
#[cfg(target_os = "macos")]
#[test]
fn an_exfat_disk_keeps_its_promises() {
    use std::process::{Command, Output};

    fn hdiutil(arguments: &[&str], path: &Path) -> Output {
        Command::new("/usr/bin/hdiutil")
            .args(arguments)
            .arg(path)
            .output()
            .unwrap()
    }
    /// Takes the disk away even if the test fails, or its folder could not be removed.
    struct Mounted<'a>(&'a Path);
    impl Drop for Mounted<'_> {
        fn drop(&mut self) {
            hdiutil(&["detach", "-force"], self.0);
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let image = directory.path().join("disk.dmg");
    let disk = directory.path().join("disk");
    fs::create_dir(&disk).unwrap();
    let created = hdiutil(
        &["create", "-size", "20m", "-fs", "ExFAT", "-volname", "TEST"],
        &image,
    );
    assert!(created.status.success(), "{created:?}");
    let mount = ["attach", "-nobrowse", "-mountpoint", disk.to_str().unwrap()];
    let attached = hdiutil(&mount, &image);
    assert!(attached.status.success(), "{attached:?}");
    let _mounted = Mounted(&disk);

    let folder = disk.join("folder");
    fs::create_dir(&folder).unwrap();
    keeps_its_promises(&folder, &folder);
}

fn given(variable: &str) -> std::path::PathBuf {
    std::env::var_os(variable).expect(variable).into()
}

/// `STF_DRIVE` is a folder on a network drive, and `STF_SERVED`, if set, the same folder as reached
/// by whoever makes the outside changes: the server itself, or another client of it.
#[test]
#[ignore = "needs a network drive"]
fn a_mounted_network_drive_keeps_its_promises() {
    let drive = given("STF_DRIVE");
    let served = std::env::var_os("STF_SERVED").map_or_else(|| drive.clone(), Into::into);
    // `STF_FOLDERS`, if set, is the same folder once more, for servers that do not let the other
    // two make folders.
    let folders = std::env::var_os("STF_FOLDERS").map_or_else(|| served.clone(), Into::into);
    let made = tempfile::tempdir_in(folders).unwrap();
    let name = made.path().file_name().unwrap();
    keeps_its_promises(&drive.join(name), &served.join(name));
}

/// Saving while the server cannot be reached fails, and leaves a whole file behind. `reach` cuts
/// the connection when given `false`, and restores it when given `true`. `theirs` is `folder` as
/// the server has it.
fn survives_losing_the_server(folder: &Path, theirs: &Path, reach: &dyn Fn(bool)) {
    let path = folder.join("a.txt");
    let theirs = theirs.join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();

    // Lost before saving.
    reach(false);
    let start = std::time::Instant::now();
    let result = file.save(text("mine"), Overwrite::Never);
    println!(
        "saving without a connection, after {:?}: {result:?}",
        start.elapsed()
    );
    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    assert_eq!(fs::read(&theirs).unwrap(), b"original");

    // The same save works once the server can be reached again.
    reach(true);
    let start = std::time::Instant::now();
    while let Err(error) = file.save(text("mine"), Overwrite::Never) {
        assert!(start.elapsed().as_secs() < 90, "{error:?}");
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    assert_eq!(fs::read(&theirs).unwrap(), b"mine");

    // Lost after the new contents are sent, but before they replace the old.
    let result = replace(&path, b"newer", || {
        reach(false);
        Ok(())
    });
    println!("losing the connection during a save: {result:?}");
    let contents = fs::read(&theirs).unwrap();
    reach(true);
    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    assert!(contents == b"mine" || contents == b"newer", "{contents:?}");
}

/// `STF_SHARE` is the name of a share of the folder `STF_SERVED`, which this removes and makes
/// again. That takes an administrator.
#[cfg(windows)]
#[test]
#[ignore = "needs a share to remove"]
fn a_removed_windows_share_does_not_damage_the_file() {
    let served = given("STF_SERVED").join("connection");
    let root = given("STF_SERVED");
    let name = std::env::var("STF_SHARE").expect("STF_SHARE");
    fs::create_dir(&served).unwrap();
    let reach = |there: bool| {
        let mut command = std::process::Command::new("net");
        command.arg("share");
        if there {
            command.arg(format!("{name}={}", root.display()));
            command.arg("/GRANT:Everyone,FULL");
        } else {
            command.args([name.as_str(), "/DELETE", "/Y"]);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    let folder = std::path::PathBuf::from(format!(r"\\localhost\{name}\connection"));
    survives_losing_the_server(&folder, &served, &reach);
}

/// Stands between a client and its server, to make the connection slow or lose it.
#[cfg(unix)]
mod relay {
    use std::{
        io::{Read, Write},
        net::{Shutdown, TcpListener, TcpStream},
        path::Path,
        process::Command,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        },
        thread,
        time::Duration,
    };

    #[derive(Default)]
    pub struct Line {
        pub lost: AtomicBool,
        pub delay_ms: AtomicU64,
        /// How many bytes went through, to show that the client really uses this way.
        pub passed: AtomicU64,
    }

    fn pass_on(mut from: TcpStream, mut to: TcpStream, line: Arc<Line>) {
        let mut bytes = [0; 64 * 1024];
        // Looks now and then whether the line was cut while nothing was being sent.
        from.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        while !line.lost.load(SeqCst) {
            let length = match from.read(&mut bytes) {
                Ok(0) => break,
                Ok(length) => length,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(_) => break,
            };
            thread::sleep(Duration::from_millis(line.delay_ms.load(SeqCst)));
            if line.lost.load(SeqCst) || to.write_all(&bytes[..length]).is_err() {
                break;
            }
            line.passed.fetch_add(length as u64, SeqCst);
        }
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    }

    /// Returns the port to connect to.
    fn start(server: String) -> (u16, Arc<Line>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let line = Arc::new(Line::default());
        let shared = line.clone();
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                if shared.lost.load(SeqCst) {
                    continue; // Dropping it closes it.
                }
                let server = TcpStream::connect(&server).unwrap();
                let back = (server.try_clone().unwrap(), client.try_clone().unwrap());
                let line = shared.clone();
                thread::spawn(move || pass_on(back.0, back.1, line));
                let line = shared.clone();
                thread::spawn(move || pass_on(client, server, line));
            }
        });
        (port, line)
    }

    /// A drive mounted through a relay, and unmounted when dropped.
    pub struct Mounted {
        pub folder: tempfile::TempDir,
        pub line: Arc<Line>,
    }

    /// Mounts with the command in `variable`, in which `{port}` and `{folder}` are filled in.
    /// `STF_SERVER` is the address of the server.
    pub fn mount(variable: &str) -> Mounted {
        let (port, line) = start(std::env::var("STF_SERVER").expect("STF_SERVER"));
        let folder = tempfile::tempdir().unwrap();
        let command = std::env::var(variable).expect(variable);
        let mut words = command.split_whitespace().map(|word| {
            word.replace("{port}", &port.to_string())
                .replace("{folder}", folder.path().to_str().unwrap())
        });
        let status = Command::new(words.next().unwrap()).args(words).status();
        assert!(status.unwrap().success(), "mounting failed");
        Mounted { folder, line }
    }

    fn unmount(folder: &Path) {
        // Linux takes root, and can let go of a drive that is still busy.
        let mut command = if cfg!(target_os = "linux") {
            let mut command = Command::new("sudo");
            command.args(["-n", "umount", "-f", "-l"]);
            command
        } else {
            let mut command = Command::new("umount");
            command.arg("-f");
            command
        };
        let _ = command.arg(folder).status();
    }

    impl Drop for Mounted {
        fn drop(&mut self) {
            self.line.lost.store(false, SeqCst);
            unmount(self.folder.path());
        }
    }
}

/// `STF_MOUNT` mounts so that a lost server is an error, and `STF_ROOT` is the folder the server
/// shares.
#[cfg(unix)]
#[test]
#[ignore = "needs a server and the right to mount"]
fn a_slow_or_lost_connection_does_not_damage_the_file() {
    use std::sync::atomic::Ordering::SeqCst;

    let drive = relay::mount("STF_MOUNT");
    let served = given("STF_ROOT").join("connection");
    fs::create_dir(&served).unwrap();
    let folder = drive.folder.path().join("connection");

    drive.line.delay_ms.store(50, SeqCst);
    let slow = folder.join("slow.txt");
    fs::write(served.join("slow.txt"), "one\r\n").unwrap();
    let mut file = File::open(&slow).unwrap();
    for typed in ["two\n", "two\nthree\n"] {
        let mut edited = file.text().clone();
        edited.set_text(typed);
        file.save(edited, Overwrite::Never).unwrap();
    }
    assert_eq!(
        fs::read(served.join("slow.txt")).unwrap(),
        b"two\r\nthree\r\n"
    );
    drive.line.delay_ms.store(0, SeqCst);
    let passed = drive.line.passed.load(SeqCst);
    assert!(passed > 0, "the client went around the relay");
    println!("{passed} bytes through the slow connection");

    // macOS waits for a lost SMB server even when asked not to, which the next test covers.
    if cfg!(target_os = "linux") {
        survives_losing_the_server(&folder, &served, &|there| {
            drive.line.lost.store(!there, SeqCst);
        });
    }
}

/// `STF_MOUNT_HARD` mounts so that the system waits for a lost server rather than giving up, as
/// a `hard` NFS mount does, and as macOS does for SMB.
#[cfg(unix)]
#[test]
#[ignore = "needs a server and the right to mount"]
fn a_hard_mount_waits_for_the_server_and_then_saves() {
    use std::{sync::atomic::Ordering::SeqCst, sync::mpsc, thread, time::Duration};

    let drive = relay::mount("STF_MOUNT_HARD");
    let served = given("STF_ROOT").join("hard");
    fs::create_dir(&served).unwrap();
    let path = drive.folder.path().join("hard").join("a.txt");
    fs::write(&path, "original").unwrap();
    let mut file = File::open(&path).unwrap();

    let line = drive.line.clone();
    let lose = move || line.lost.store(true, SeqCst);
    let restore = || drive.line.lost.store(false, SeqCst);
    // Not a scoped thread, so that a save that never ends fails the test instead of hanging it.
    let (done, saved) = mpsc::channel();
    let theirs = served.join("a.txt");

    // Lost before saving.
    lose();
    let first = done.clone();
    thread::spawn(move || first.send(file.save(text("mine"), Overwrite::Never)));
    let meanwhile = saved.recv_timeout(Duration::from_secs(10));
    assert!(meanwhile.is_err(), "the save gave up: {meanwhile:?}");
    assert_eq!(fs::read(&theirs).unwrap(), b"original");
    restore();
    let result = saved.recv_timeout(Duration::from_secs(90));
    result.expect("the save is still waiting").unwrap();
    assert_eq!(fs::read(&theirs).unwrap(), b"mine");

    // Lost after the new contents are sent, but before they replace the old.
    thread::spawn(move || {
        done.send(replace(&path, b"newer", || {
            lose();
            Ok(())
        }))
    });
    let meanwhile = saved.recv_timeout(Duration::from_secs(10));
    assert!(meanwhile.is_err(), "the save gave up: {meanwhile:?}");
    assert_eq!(fs::read(&theirs).unwrap(), b"mine");
    restore();
    let result = saved.recv_timeout(Duration::from_secs(90));
    let result = result.expect("the save is still waiting");
    println!("after waiting in the middle of a save: {result:?}");
    // Some clients cannot pick up where they left off. Then it is an error, and either file whole.
    let contents = fs::read(&theirs).unwrap();
    match result {
        Ok(()) => assert_eq!(contents, b"newer"),
        Err(_) => assert!(contents == b"mine" || contents == b"newer", "{contents:?}"),
    }
}
