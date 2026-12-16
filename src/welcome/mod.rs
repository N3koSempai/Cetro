//! First run: a short presentation. It is shown once; the browser needs nothing to be accepted,
//! since Cetro is free software (GPL-3.0-or-later, see `LICENSE`).

pub mod ui;
mod art;

use std::path::{Path, PathBuf};

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("welcome-seen")
}

/// Versions that asked for a license to be accepted left this file; whoever accepted it has seen
/// the presentation.
fn legacy(data_dir: &Path) -> PathBuf {
    data_dir.join("license-accepted")
}

/// Whether the presentation still has to be shown.
pub fn pending(data_dir: &Path) -> bool {
    !file(data_dir).exists() && !legacy(data_dir).exists()
}

/// Remembers that the presentation was seen. If it cannot be written, it is shown again next time.
pub fn finish(data_dir: &Path) {
    let written = std::fs::create_dir_all(data_dir).and_then(|()| std::fs::write(file(data_dir), ""));
    if let Err(e) = written {
        eprintln!("[welcome] cannot save that the presentation was seen: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_presentation_is_shown_once_and_never_to_who_accepted_the_old_license() {
        let dir = std::env::temp_dir().join(format!("cetro-welcome-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(pending(&dir));
        finish(&dir);
        assert!(!pending(&dir));
        std::fs::remove_file(file(&dir)).unwrap();
        assert!(pending(&dir));
        std::fs::write(legacy(&dir), "digest").unwrap();
        assert!(!pending(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
