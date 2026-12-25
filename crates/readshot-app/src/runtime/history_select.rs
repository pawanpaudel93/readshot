//! Which History records are visible and selected (search, keyboard
//! moves) and where their files are: logic behind the History window,
//! kept out of its view.

use std::path::PathBuf;

// Search semantics live in readshot-core (shared with the MCP
// server's search_captures tool) so the two surfaces can't drift.
pub(crate) use readshot_core::history::record_matches_query as record_matches;

/// The records the History window holds, newest first, and which of them
/// the search shows.
///
/// Matching reads every record's whole text, and one key press asks for
/// the same answer several times (the selection, each view build), so the
/// answers are kept. A query that contains an earlier one can only match
/// among that one's matches, so typing on reads just those, and deleting
/// a character finds its answer still there. Any change to the records
/// forgets them all.
#[derive(Default)]
pub struct HistoryRecords {
    records: Vec<readshot_core::CaptureRecord>,
    /// Queries (trimmed, lowercase), each containing the one before it,
    /// with the positions of the records it matches.
    searches: std::cell::RefCell<Vec<(String, Vec<usize>)>>,
}

impl From<Vec<readshot_core::CaptureRecord>> for HistoryRecords {
    fn from(records: Vec<readshot_core::CaptureRecord>) -> Self {
        Self {
            records,
            searches: Default::default(),
        }
    }
}

impl std::ops::Deref for HistoryRecords {
    type Target = [readshot_core::CaptureRecord];

    fn deref(&self) -> &Self::Target {
        &self.records
    }
}

impl std::ops::DerefMut for HistoryRecords {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.searches.get_mut().clear();
        &mut self.records
    }
}

impl HistoryRecords {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The records `query` shows (all of them when it is blank).
    pub(crate) fn visible(&self, query: &str) -> Vec<&readshot_core::CaptureRecord> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.records.iter().collect();
        }
        let mut searches = self.searches.borrow_mut();
        while searches.last().is_some_and(|(wider, _)| !q.contains(wider)) {
            searches.pop();
        }
        if searches.last().is_none_or(|(last, _)| *last != q) {
            let matches = |i: &usize| record_matches(&self.records[*i], &q);
            let found = match searches.last() {
                Some((_, among)) => among.iter().copied().filter(matches).collect(),
                None => (0..self.records.len()).filter(matches).collect(),
            };
            searches.push((q, found));
        }
        let found = searches.last().map_or(&[][..], |(_, found)| found);
        found.iter().map(|&i| &self.records[i]).collect()
    }
}

pub(crate) fn visible_history_ids(
    records: &HistoryRecords,
    query: &str,
) -> Vec<readshot_core::Uuid> {
    records.visible(query).iter().map(|r| r.id).collect()
}

pub(crate) fn history_record_visible(
    records: &HistoryRecords,
    query: &str,
    id: readshot_core::Uuid,
) -> bool {
    visible_history_ids(records, query).contains(&id)
}

pub(crate) fn preferred_history_selection(
    records: &HistoryRecords,
    query: &str,
    current: Option<readshot_core::Uuid>,
) -> Option<readshot_core::Uuid> {
    let visible = visible_history_ids(records, query);
    current
        .filter(|id| visible.contains(id))
        .or_else(|| visible.first().copied())
}

pub(crate) fn adjacent_history_selection(
    records: &HistoryRecords,
    query: &str,
    current: Option<readshot_core::Uuid>,
    delta: isize,
) -> Option<readshot_core::Uuid> {
    let visible = visible_history_ids(records, query);
    if visible.is_empty() {
        return None;
    }
    let current_idx = current
        .and_then(|id| visible.iter().position(|candidate| *candidate == id))
        .unwrap_or(0);
    let max = visible.len() as isize - 1;
    let next_idx = (current_idx as isize + delta).clamp(0, max) as usize;
    visible.get(next_idx).copied()
}

pub(crate) fn visible_history_text(records: &HistoryRecords, query: &str) -> String {
    records
        .visible(query)
        .into_iter()
        .filter_map(|r| r.ocr_text.as_deref())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(crate) fn visible_history_text_count(records: &HistoryRecords, query: &str) -> usize {
    records
        .visible(query)
        .iter()
        .filter(|r| {
            r.ocr_text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
        })
        .count()
}

/// Load + decode a PNG file off the main thread so a multi-MB Retina
/// capture doesn't stall the GUI runtime. Returns the decoded image
/// in the same `RgbaImage` shape the capture pipeline produces.
pub(crate) async fn load_png_async(path: PathBuf) -> Result<image::RgbaImage, image::ImageError> {
    tokio::task::spawn_blocking(move || -> Result<image::RgbaImage, image::ImageError> {
        let dyn_img = image::ImageReader::open(&path)?
            .with_guessed_format()?
            .decode()?;
        Ok(dyn_img.to_rgba8())
    })
    .await
    .unwrap_or_else(|join_err| {
        // Surface a join failure as an IO error so the caller's
        // `Result<RgbaImage, ImageError>` handling stays uniform.
        Err(image::ImageError::IoError(std::io::Error::other(format!(
            "blocking task panicked: {join_err}"
        ))))
    })
}

/// The image of `record` History may show or hand out: `None` while it
/// is withheld (`scrub_pending`, a redaction being written). Its image is
/// then set aside and nothing is at its path, except in the instant
/// after a crash between marking it and setting it aside: this check
/// covers that too.
pub(crate) fn history_png_path(
    root: &std::path::Path,
    record: &readshot_core::CaptureRecord,
) -> Option<PathBuf> {
    (!record.scrub_pending).then(|| readshot_core::FsHistoryStore::abs_png_path(root, record))
}

/// `record`'s thumbnail, as [`history_png_path`].
pub(crate) fn history_thumbnail_path(
    root: &std::path::Path,
    record: &readshot_core::CaptureRecord,
) -> Option<PathBuf> {
    (!record.scrub_pending).then(|| readshot_core::FsHistoryStore::abs_thumbnail_path(root, record))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Typing, deleting and replacing characters show what matching every
    /// record afresh shows, and a changed record is matched again.
    #[test]
    fn a_search_shows_what_matching_every_record_shows() {
        let texts = ["Invoice", "in voice", "INVITE", "Σοφός", "nothing", ""];
        let mut records: HistoryRecords = texts
            .iter()
            .map(|t| {
                let mut r = readshot_core::CaptureRecord::new(chrono::Utc::now(), 800, 600, "main");
                r.ocr_text = Some(t.to_string());
                r
            })
            .collect::<Vec<_>>()
            .into();
        for q in [
            "", "i", "in", "inv", "invo", "inv", "inx", "in", "n", " No ", "80", "zzz", "Σ", "",
        ] {
            let q_lower = q.trim().to_lowercase();
            let expected: Vec<_> = records
                .iter()
                .filter(|r| record_matches(r, &q_lower))
                .map(|r| r.id)
                .collect();
            assert_eq!(visible_history_ids(&records, q), expected, "{q:?}");
            assert_eq!(visible_history_ids(&records, q), expected, "{q:?} again");
        }
        // Redacted since: its old text finds nothing.
        assert_eq!(records.visible("invo").len(), 1);
        records[0].ocr_text = Some("███".into());
        assert!(records.visible("invo").is_empty());
    }
}
