//! Which rows of a long transcript are built. A row holds a text editor and is as tall as its text wraps, so its
//! height isn't known until it has been laid out. A sensor around each row says when it comes near the view and how
//! tall it turned out; the others are left as space of the same height, so the scroll position holds.

use std::collections::{HashMap, HashSet};

/// How far outside the view a row is already built.
pub const AHEAD: f32 = 500.0;
/// Text editor line height at size 14, and roughly how wide an average character is.
const LINE_HEIGHT: f32 = 18.2;
const CHAR_WIDTH: f32 = 7.0;
/// Who spoke and when, beside the text.
const LABEL_HEIGHT: f32 = 31.5;
/// The row's padding above and below.
const PADDING: f32 = 20.0;
/// What the row holds beside its text: the speaker column, the copy button and the spacing.
const BESIDE_TEXT: f32 = 120.0 + 29.0 + 2.0 * 14.0;

#[derive(Debug, Default)]
pub struct LazyRows {
    near: HashSet<usize>,
    heights: HashMap<usize, f32>,
    /// The row last clicked or selected in: it stays built, so its selection and keyboard focus survive scrolling.
    active: Option<usize>,
    /// Goes up on [`LazyRows::reset`], so the sensors report again.
    generation: u64,
}

impl LazyRows {
    /// Another transcript is shown.
    pub fn reset(&mut self) {
        self.near.clear();
        self.heights.clear();
        self.active = None;
        self.generation += 1;
    }

    /// The same rows with other text, so the heights of those left out are no longer known. A row on screen keeps
    /// its height: its sensor only reports again when that changes.
    pub fn forget_heights(&mut self) {
        let (near, active) = (&self.near, self.active);
        self.heights
            .retain(|row, _| near.contains(row) || active == Some(*row));
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether row `row`, `height` tall, is built. A sensor goes by a row's ends, so one so tall that both can be
    /// far off while its middle is on screen is always built.
    pub fn builds(&self, row: usize, height: f32) -> bool {
        height > 2.0 * AHEAD || self.near.contains(&row) || self.active == Some(row)
    }

    pub fn came_near(&mut self, row: usize) {
        self.near.insert(row);
    }

    pub fn went_away(&mut self, row: usize) {
        self.near.remove(&row);
    }

    pub fn touched(&mut self, row: usize) {
        self.active = Some(row);
    }

    /// The row was laid out `height` tall. The size of the space standing in for a row is not its height.
    pub fn measured(&mut self, row: usize, height: f32) {
        if self.builds(row, height) {
            self.heights.insert(row, height);
        }
    }

    /// How tall row `row` is, or is taken to be until it has been built once.
    pub fn height(&self, row: usize, chars: usize, width: f32) -> f32 {
        self.heights
            .get(&row)
            .copied()
            .unwrap_or_else(|| estimate(chars, width))
    }
}

/// The height of a row with `chars` characters of text, in a list `width` wide.
fn estimate(chars: usize, width: f32) -> f32 {
    let per_line = (((width - BESIDE_TEXT) / CHAR_WIDTH) as usize).max(10);
    let lines = chars.div_ceil(per_line).max(1);
    (lines as f32 * LINE_HEIGHT).max(LABEL_HEIGHT) + PADDING
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_rows_near_the_view_and_the_one_in_use_are_built() {
        let mut rows = LazyRows::default();
        assert!(!rows.builds(0, 50.0));
        rows.came_near(0);
        rows.came_near(1);
        rows.touched(1);
        rows.went_away(0);
        rows.went_away(1);
        assert!(!rows.builds(0, 50.0));
        assert!(rows.builds(1, 50.0), "the selection stays");
        assert!(
            rows.builds(0, 3.0 * AHEAD),
            "a very tall row is never left out"
        );
    }

    #[test]
    fn a_measured_height_is_kept_once_the_row_is_gone() {
        let mut rows = LazyRows::default();
        let guess = rows.height(3, 80, 940.0);
        // the space standing in for it is not a measurement
        rows.measured(3, 999.0);
        assert_eq!(rows.height(3, 80, 940.0), guess);
        rows.came_near(3);
        rows.measured(3, 88.0);
        // on screen while the text changes: it would not report the same height a second time
        rows.forget_heights();
        rows.went_away(3);
        assert_eq!(rows.height(3, 80, 940.0), 88.0);
        rows.forget_heights();
        assert_eq!(rows.height(3, 80, 940.0), guess);
    }

    #[test]
    fn another_transcript_starts_over() {
        let mut rows = LazyRows::default();
        rows.came_near(2);
        rows.touched(2);
        let before = rows.generation();
        rows.reset();
        assert!(!rows.builds(2, 50.0));
        assert_ne!(rows.generation(), before);
    }

    #[test]
    fn the_guess_grows_with_the_text_and_shrinks_with_the_width() {
        assert_eq!(estimate(0, 940.0), LABEL_HEIGHT + PADDING);
        assert!(estimate(2000, 940.0) > estimate(200, 940.0));
        assert!(estimate(2000, 500.0) > estimate(2000, 940.0));
        // a width smaller than what is beside the text still gives a finite height
        assert!(estimate(100, 0.0).is_finite());
    }
}
