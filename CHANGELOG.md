# Changelog

This project follows [Semantic Versioning](https://semver.org/). Before 1.0, a change in the
second number may break the API.

## [Unreleased]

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
