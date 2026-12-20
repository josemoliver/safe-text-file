# safe-text-file

Open and save a user's text file without quietly damaging it. Made for editors and other
programs that change files they did not create.

- **What you did not edit stays as it was:** the byte order mark, and each line's `\n`, `\r\n`
  or `\r`, even when a file mixes them.
- **Outside changes are noticed:** if the file changed or vanished after you opened it, saving
  fails instead of overwriting.
- **No half-written files:** the new contents go to a temporary file beside the target, which
  then replaces it.
- **Protection is respected:** a file you may not write is not replaced.

## Which function?

| To | Use |
|---|---|
| Edit a text file and save it, noticing outside changes | `File::open`, then `save` |
| Save text under another name, or for the first time, and go on editing it there | `File::save_as` |
| Go on with a draft kept from an earlier run, noticing changes made since | `File::resume` |
| Write bytes to a file, new or existing | `replace` |
| The same for settings or drafts: on Unix, a new file is readable by its owner only | `replace_private` |
| Write a file only if there is none | `create_new` |
| Read a regular file, up to a size limit | `read_bytes` |
| Convert between a file's bytes and editor text, without touching the disk | `Text` |

For files that only your own program writes, such as a cache, the
[`tempfile`](https://docs.rs/tempfile) crate alone is often enough. This crate is for files that
belong to the user and that other programs may change.

## Use

```toml
[dependencies]
safe-text-file = "0.1"
```

To serialize `Text` and `LineEnding`, for instance to send them to a web view, turn on the
`serde` feature:

```toml
[dependencies]
safe-text-file = { version = "0.1", features = ["serde"] }
```

Open, edit and save:

```rust,no_run
use safe_text_file::{Error, File, Overwrite};

fn main() -> Result<(), Error> {
    let mut file = File::open("notes.txt")?;

    let mut text = file.text().clone();
    let mut edited = text.text.clone();
    // The last line may not have ended.
    if !edited.is_empty() && !edited.ends_with('\n') {
        edited.push('\n');
    }
    edited.push_str("One more line.\n");
    text.set_text(&edited);

    match file.save(text, Overwrite::Never) {
        Err(Error::Changed) => println!("Someone else edited the file. Nothing was written."),
        other => other?,
    }
    Ok(())
}
```

The text you work with always uses `\n`. The original endings are kept beside it:

```rust
use safe_text_file::Text;

let mut text = Text::decode(b"one\r\ntwo\r\n")?;
assert_eq!(text.text, "one\ntwo\n");

text.set_text("one\nand a half\ntwo\n");
assert_eq!(text.encode()?, b"one\r\nand a half\r\ntwo\r\n");
# Ok::<(), safe_text_file::Error>(())
```

To show or convert line endings, use `usual_ending`, `has_mixed_endings` and `set_endings`.

For files larger than the default limit of 16 MiB:

```rust,no_run
let file = safe_text_file::File::options()
    .max_bytes(64 * 1024 * 1024)
    .open("big.log")?;
# Ok::<(), safe_text_file::Error>(())
```

For "Save As", or the first save of an untitled document:

```rust,no_run
use safe_text_file::{File, LineEnding, Overwrite, Text};

let text = Text::new("Hello\n", LineEnding::Lf);
// `Never` fails if there is a file already. Use `Always` once the person agreed to replace it.
let file = File::save_as("copy.txt", text, Overwrite::Never)?;
# Ok::<(), safe_text_file::Error>(())
```

To write bytes you already have, with your own last-moment check:

```rust,no_run
safe_text_file::replace("report.html", b"<p>Done</p>", || Ok(()))?;
# Ok::<(), safe_text_file::Error>(())
```

To write a file only if there is none, leaving alone whatever is already there:

```rust,no_run
safe_text_file::create_new("notes.txt", b"Hello\n")?;
# Ok::<(), safe_text_file::Error>(())
```

## When the file changed on disk

| Call | Changed outside | Deleted |
|---|---|---|
| `save(text, Overwrite::Never)` | `Error::Changed` | `Error::Missing` |
| `save(text, Overwrite::Always)` | overwrites | writes it again |
| `save(text, Overwrite::Revision(&revision))` | overwrites only that revision | `Error::Missing` |
| `recreate(text)` | `Error::Changed` | writes it again |

Use `external_copy` to read what is on disk, show its `text` to the person, and pass its `revision`
back as `Overwrite::Revision`. A later edit then cannot be overwritten unseen. If the copy on disk
is not text, `external_copy` fails with `Error::Encoding`, but `external_revision` still gives its
revision.

To notice changes made while your program was not running, store `baseline()` with the draft, and
open the file with `File::resume`.

To merge instead of asking, open the file again and repeat the edit, as
[`examples/conflict.rs`](https://github.com/josemoliver/safe-text-file/blob/main/examples/conflict.rs)
does.

## Errors

`Error` may gain variants, so a `match` needs a `_` arm. `Error::Io` names the file it was
about. The reason the system gave is its `source()` and not part of the message, so print both:

```rust
use std::error::Error as _;

if let Err(error) = safe_text_file::File::open("no such file.txt") {
    eprint!("{error}");
    if let Some(reason) = error.source() {
        eprint!(": {reason}");
    }
    eprintln!();
}
```

`Error::Encoding` is for a file that cannot be read as text, and `Error::Nul` for text that cannot
be written because it contains NUL.

`Error::Interrupted` can only happen on Windows, when the system fails part way through replacing
a file and the old contents cannot be put back. Nothing is deleted, and it names the files that
hold the old and the new contents: show them to the person.

## Permissions

| | Unix | Windows |
|---|---|---|
| Existing file | Keeps its permissions (on Linux and macOS also its ACL), and owner and group where allowed | `ReplaceFileW` keeps its access control list and attributes |
| New file from `create_new`, `replace` or `recreate` | As any new file (subject to the umask) | Inherits from the folder |
| New file from `replace_private` | Owner only | Inherits from the folder |

If the group of an existing file cannot be kept, the group and everyone else are left only the
access that both had, so `0640` becomes `0600`.

## Limits

Read these before relying on the crate.

### Saving

- **This is not a lock.** Another program can still write in the instant after the last check.
- **The folder must be writable** too, as the temporary file is made there. `is_readonly` only
  tells about the file.
- **Network and other drives:** saving is tested on a Windows share, an exFAT disk on macOS, and
  NFS and SMB from Linux and macOS, each served by the same machine. One real file server, Samba
  on Linux, has been tried from Windows. Where a drive cannot rename without overwriting, as with
  exFAT on macOS, a file from `create_new` or `recreate` is empty for a moment before its contents
  appear.
- **Outside changes on network drives** can be seen late, because the system caches. On SMB, from
  Windows, Linux or macOS, a change made on the server itself, not through SMB, may go unnoticed
  and be overwritten. Just after another computer deletes a file, `recreate` may still refuse.
- **A lost connection** makes a save fail with `Error::Io` on a Windows share and on an NFS or SMB
  `soft` mount from Linux. It instead makes the save wait for the server on a `hard` NFS mount,
  the usual default, and on SMB from macOS. Call from a thread of its own if that matters.
- **Folder syncing** after a save is done on Unix only, and a failure there is not reported.

### Contents

- **UTF-8 only.** UTF-16 and other encodings are refused, as is text containing NUL.
- **16 MiB** at most by default. `File::options().max_bytes(..)` changes that, but the whole
  file is held in memory, and read again each time it is checked for outside changes.
- **Mixed endings:** `set_text` can move endings between lines that lie between two separate
  edits.

### What is not preserved

- **Hard links** to a replaced file keep the old contents.
- **Symlinks:** `File::open` and `File::save_as` follow them. On Unix `replace` and `replace_private` replace the
  link itself with a regular file; on Windows they fail if it leads to an existing file.
  Canonicalize the path first to write to the file it leads to.
- **Extended attributes** are not carried over on Linux and macOS. ACLs are, except NFSv4 ones on
  Linux.

### Windows and leftovers

- **`File::path` on Windows** starts with `\\?\`, which some programs do not accept.
- **Partial failure on Windows:** recovery when `ReplaceFileW` fails part way is tested only by
  simulating what Microsoft documents.
- **Temporary files** named like `.notes.txt.Ab12Cd` can be left behind if the process is killed.
  On Windows one ending in `~` holds the old contents, and can also be left behind if another
  program has it open.

## Platforms

Tested on Windows 11, Ubuntu 24.04 and, in CI, macOS 26. Requires Rust 1.90 or later.

## License

MIT; see the `LICENSE` file.
