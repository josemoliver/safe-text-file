//! Adds a line to a file, and starts again from the newer copy if someone else saved first.
//!
//! `cargo run --example conflict -- notes.txt "One more line."`

use safe_text_file::{Error, File, Overwrite};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or("usage: conflict <file> [line]")?;
    let line = args.next().unwrap_or_else(|| "One more line.".into());
    let line = line.to_string_lossy();

    for _ in 0..5 {
        let mut file = File::open(&path)?;
        let mut text = file.text().clone();
        let mut edited = text.text.clone();
        if !edited.is_empty() && !edited.ends_with('\n') {
            edited.push('\n');
        }
        edited.push_str(&line);
        edited.push('\n');
        text.set_text(&edited);

        match file.save(text, Overwrite::Never) {
            // Nothing was written. Read the newer copy and make the edit to that.
            Err(Error::Changed) => continue,
            saved => return Ok(saved?),
        }
    }
    Err("the file keeps changing".into())
}
