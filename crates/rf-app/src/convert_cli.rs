//! `rustyfiles convert <files...> --to <format> [--quality 1-100] [--max <px>]`: the converter from a terminal or a script (step 1d of
//! the converter's plan). The same work as the right-click menu's Convert (`rf_win::convert::pictures`): the new files go next to the
//! originals and never replace a file. No window, no settings: it prints one line a file ("source -> new" or "source: why") where the
//! caller reads (`state_api::write_out`), and exits 0 when every file was converted, 1 when some were not, 2 for a command it cannot
//! read (with the usage).

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use rf_convert::{PictureFormat, PictureOptions, TextFormat};

pub const ARG: &str = "convert";

/// What the files are to become: a picture format, or a text one (plain text, Markdown, HTML).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Picture(PictureFormat),
    Text(TextFormat),
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
pub struct Job {
    pub files: Vec<PathBuf>,
    pub format: Target,
    pub quality: u8,
    pub max_side: Option<u32>,
}

const USAGE: &str = "usage: rustyfiles convert <files...> --to <png|jpg|webp|jxl|bmp|tif|gif|ico|qoi|md|html|txt> [--quality 1-100] [--max <pixels>]";

/// Reads the words after `convert`. A format is named by its extension (`png`, `jpg`, `jpeg`, `tiff`, `jxl`…), in any case.
pub fn parse(args: &[String]) -> Result<Job, String> {
    let mut files = Vec::new();
    let (mut format, mut quality, mut max_side) = (None, 90u8, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--to" => {
                let v = value("--to")?;
                let ext = v.trim_start_matches('.').to_ascii_lowercase();
                let target = PictureFormat::of_ext(&ext).map(Target::Picture).or_else(|| TextFormat::of_ext(&ext).map(Target::Text));
                format = Some(target.ok_or_else(|| format!("unknown format: {v}"))?);
            }
            "--quality" => {
                let v = value("--quality")?;
                quality = v.parse::<u8>().ok().filter(|q| (1..=100).contains(q)).ok_or_else(|| format!("--quality takes 1 to 100, not {v}"))?;
            }
            "--max" => {
                let v = value("--max")?;
                max_side = Some(v.parse::<u32>().ok().filter(|m| *m >= 1).ok_or_else(|| format!("--max takes a number of pixels, not {v}"))?);
            }
            s if s.starts_with("--") => return Err(format!("unknown option: {s}")),
            s => files.push(PathBuf::from(s)),
        }
    }
    let format = format.ok_or("--to is missing")?;
    if files.is_empty() {
        return Err("no files given".into());
    }
    Ok(Job { files, format, quality, max_side })
}

/// Runs `rustyfiles convert …` (the words after `convert`). The exit code.
pub fn run(args: &[String]) -> i32 {
    let job = match parse(args) {
        Ok(job) => job,
        Err(why) => {
            crate::state_api::write_out(&format!("{why}\n{USAGE}"));
            return 2;
        }
    };
    // relative names are the terminal's folder's
    let here = std::env::current_dir().unwrap_or_default();
    let files: Vec<PathBuf> = job.files.iter().map(|f| if f.is_absolute() { f.clone() } else { here.join(f) }).collect();
    let outcomes = match job.format {
        Target::Picture(format) => {
            let options = PictureOptions { quality: job.quality, max_side: job.max_side, ..PictureOptions::default() };
            let never = AtomicBool::new(false);
            // (a file that is no picture is said as such, not as a picture that could not be read)
            let (pictures, others): (Vec<PathBuf>, Vec<PathBuf>) = files.iter().cloned().partition(|f| rf_convert::is_picture(&rf_convert::ext_of(f)));
            let mut outcomes: Vec<rf_win::convert::Outcome> =
                others.into_iter().map(|f| rf_win::convert::Outcome { result: Err(anyhow::anyhow!("not a picture the converter takes")), source: f }).collect();
            outcomes.extend(rf_win::convert::pictures(&pictures, format, &options, &never, &|_, _, _| {}));
            outcomes
        }
        // (text files are quick: one after another)
        Target::Text(format) => files
            .iter()
            .map(|f| rf_win::convert::Outcome { source: f.clone(), result: rf_convert::convert_text_file(f, format) })
            .collect(),
    };
    let mut failed = 0;
    for o in &outcomes {
        match &o.result {
            Ok(new) => crate::state_api::write_out(&format!("{} -> {}", o.source.display(), new.display())),
            Err(e) => {
                failed += 1;
                crate::state_api::write_out(&format!("{}: {e:#}", o.source.display()));
            }
        }
    }
    i32::from(failed > 0 || outcomes.len() < files.len())
}

#[cfg(test)]
mod tests {
    use super::{Job, Target, parse};
    use rf_convert::{PictureFormat, TextFormat};
    use std::path::PathBuf;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn a_command_line_is_read_and_a_wrong_one_is_said() {
        assert_eq!(
            parse(&words("a.png b.heic --to JPG --quality 80 --max 1920")),
            Ok(Job { files: vec![PathBuf::from("a.png"), PathBuf::from("b.heic")], format: Target::Picture(PictureFormat::Jpeg), quality: 80, max_side: Some(1920) })
        );
        assert_eq!(parse(&words("x.png --to .webp")).map(|j| (j.format, j.quality, j.max_side)), Ok((Target::Picture(PictureFormat::Webp), 90, None)));
        assert_eq!(parse(&words("notes.md --to HTML")).map(|j| j.format), Ok(Target::Text(TextFormat::Html)));
        assert!(parse(&words("x.png")).is_err(), "no format");
        assert!(parse(&words("--to png")).is_err(), "no files");
        assert!(parse(&words("x.png --to docx")).is_err());
        assert!(parse(&words("x.png --to png --quality 0")).is_err());
        assert!(parse(&words("x.png --to png --quality")).is_err(), "a value missing at the end");
        assert!(parse(&words("x.png --to png --fast")).is_err());
    }
}
