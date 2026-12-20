# Changelog

This project follows [Semantic Versioning](https://semver.org/). Before 1.0, a change in the
second number may break the API.

## [0.1.2] - 2026-12-20

### Added

- `File::save_as`, and `Options::save_as` for another size limit, write text to a new or existing
  file and return it opened, without reading it back.
- `File::external_copy` gives the text on disk together with its revision, from one read, so that
  what a person is shown is what they agree to overwrite.
- `File::resume`, and `Options::resume` for another size limit, open a file to go on with a draft
  from an earlier run. Given the `baseline` stored with it, changes made since are noticed.
- `Text::new` and `Text::default` make text that did not come from a file.
- `Text::usual_ending`, `Text::has_mixed_endings` and `Text::set_endings` tell and convert line
  endings.

## [0.1.1] - 2026-12-20

### Fixed

- On macOS, a replaced file keeps its own ACL instead of taking on the one its folder hands down,
  and a new file from `replace_private` takes on none. Either could open a file to others.
- On macOS, saving to SMB shares works, as does `create_new` on drives such as exFAT that cannot
  rename without overwriting.
- On Windows, a lost network share is reported as `Error::Io`, not as a deleted file.
- A line ending in `\r` followed by an empty one ending in `\n` is no longer read back as one
  line: `Text::set_text` keeps them apart, and `Text::encode` refuses them with `Error::Newlines`.
- `File::is_readonly` is no longer `true` after a `save` that wrote the file.

### Changed

- The README says which drives and file servers saving was tried on, and that a change made on an
  SMB server itself may go unnoticed and be overwritten.

## [0.1.0] - 2026-12-20

First version, taken from [OxideNotes](https://github.com/josemoliver/OxideNotes).

- Open and save UTF-8 text while keeping its byte order mark and each line's ending.
- Detect changes made on disk since the file was opened, including a file replaced by an
  identical one.
- Replace files through a temporary file, using `ReplaceFileW` on Windows.
- Put the old contents back if `ReplaceFileW` fails part way, or else keep every copy and name
  them in `Error::Interrupted`.
- Keep POSIX ACLs on Linux, and never widen access when a file's group cannot be kept.
- Edit text with `Text::set_text`, which works out the line endings.
- Say what a save may overwrite with `Overwrite`: nothing, anything, or one reviewed revision.
- Serialize `Text` and `LineEnding` with the optional `serde` feature.
- Refuse to replace a file the user may not write.
- Refuse files over 16 MiB, or another limit set with `File::options`.
- Errors from the system name the file they were about, and give the reason as their source.
- Write to Windows paths longer than 260 characters.
- Refuse to write text containing NUL, with `Error::Nul`.
- Write a new file without overwriting anything, with `create_new`.
